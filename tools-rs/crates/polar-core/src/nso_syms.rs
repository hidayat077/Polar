//! Dynamic symbol extraction from Switch `NSO0`/`NRO0` images (`MOD0` -> ELF64/ELF32
//! `.dynamic`/`.dynsym`/`.dynstr`) and host HLE hook scanner (port of `dm/tools/nso_syms.py`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;

use crate::error::{PolarError, Result};

/// One dynamic symbol entry from a module's `.dynsym`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynSym {
    pub name: String,
    pub defined: bool,
    pub bind: u8,
}

#[derive(Debug, Clone, Copy)]
struct DynTable {
    strtab: usize,
    symtab: usize,
    hash: Option<usize>,
    is_elf64: bool,
}

fn parse_dyn(img: &[u8]) -> Result<DynTable> {
    if img.len() < 8 {
        return Err(PolarError::InvalidInput(
            "image too short for MOD0".to_owned(),
        ));
    }
    let mod0 = read_u32_le(img, 4)? as usize;
    if mod0.checked_add(8).is_none_or(|e| e > img.len()) || &img[mod0..mod0 + 4] != b"MOD0" {
        return Err(PolarError::InvalidInput("no MOD0".to_owned()));
    }
    let rel_dyn = read_i32_le(img, mod0 + 4)?;
    let dyn_off = (mod0 as i64)
        .checked_add(i64::from(rel_dyn))
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| PolarError::InvalidInput("invalid MOD0 dynamic offset".to_owned()))?;

    for is_elf64 in [true, false] {
        let step = if is_elf64 { 16usize } else { 8usize };
        let mut tags = BTreeMap::<i64, u64>::new();
        for i in 0..4096usize {
            let at = dyn_off.saturating_add(i * step);
            if at + step > img.len() {
                break;
            }
            let (t, v) = if is_elf64 {
                (read_i64_le(img, at)?, read_u64_le(img, at + 8)?)
            } else {
                (
                    i64::from(read_i32_le(img, at)?),
                    u64::from(read_u32_le(img, at + 4)?),
                )
            };
            if t == 0 {
                break;
            }
            tags.entry(t).or_insert(v);
        }
        if let (Some(&strtab), Some(&symtab)) = (tags.get(&5), tags.get(&6)) {
            let strtab_u = usize::try_from(strtab).unwrap_or(usize::MAX);
            let symtab_u = usize::try_from(symtab).unwrap_or(usize::MAX);
            if strtab_u > 0 && strtab_u < img.len() && symtab_u > 0 && symtab_u < img.len() {
                let hash = tags
                    .get(&4)
                    .and_then(|&h| usize::try_from(h).ok())
                    .filter(|&h| h + 8 <= img.len());
                return Ok(DynTable {
                    strtab: strtab_u,
                    symtab: symtab_u,
                    hash,
                    is_elf64,
                });
            }
        }
    }

    Err(PolarError::InvalidInput(
        "no dynamic symbol and string tables".to_owned(),
    ))
}

fn sym_count(img: &[u8], dt: DynTable) -> usize {
    let ent = if dt.is_elf64 { 24usize } else { 16usize };
    if let Some(hash_off) = dt.hash {
        if let Ok(n) = read_u32_le(img, hash_off + 4) {
            return n as usize;
        }
    }
    dt.strtab.saturating_sub(dt.symtab) / ent
}

fn read_latin1_cstr(img: &[u8], off: usize) -> Option<String> {
    let tail = img.get(off..)?;
    let nul = tail.iter().position(|&b| b == 0)?;
    Some(tail[..nul].iter().map(|&b| char::from(b)).collect())
}

/// Extract all non-empty dynamic symbols `(name, defined, bind)` from a loaded module image.
pub fn dynsyms(img: &[u8]) -> Result<Vec<DynSym>> {
    let dt = parse_dyn(img)?;
    let ent = if dt.is_elf64 { 24usize } else { 16usize };
    let n = sym_count(img, dt);
    let mut out = Vec::new();
    for i in 1..n {
        let at = dt.symtab.saturating_add(i * ent);
        if at + ent > img.len() {
            break;
        }
        let (name_off, info, shndx) = if dt.is_elf64 {
            (
                read_u32_le(img, at)? as usize,
                img[at + 4],
                read_u16_le(img, at + 6)?,
            )
        } else {
            (
                read_u32_le(img, at)? as usize,
                img[at + 12],
                read_u16_le(img, at + 14)?,
            )
        };
        if let Some(name) = read_latin1_cstr(img, dt.strtab.saturating_add(name_off)) {
            if !name.is_empty() {
                out.push(DynSym {
                    name,
                    defined: shndx != 0,
                    bind: info >> 4,
                });
            }
        }
    }
    Ok(out)
}

/// Extract defined dynamic symbols `{name -> (offset, size)}`. Returns empty map on unreadable tables.
pub fn defined(img: &[u8]) -> BTreeMap<String, (u64, u64)> {
    let Ok(dt) = parse_dyn(img) else {
        return BTreeMap::new();
    };
    let ent = if dt.is_elf64 { 24usize } else { 16usize };
    let n = sym_count(img, dt);
    let mut out = BTreeMap::new();
    for i in 1..n {
        let at = dt.symtab.saturating_add(i * ent);
        if at + ent > img.len() {
            break;
        }
        let parsed = if dt.is_elf64 {
            (
                read_u32_le(img, at).ok().map(|v| v as usize),
                read_u64_le(img, at + 8).ok(),
                read_u64_le(img, at + 16).ok(),
                read_u16_le(img, at + 6).ok(),
            )
        } else {
            (
                read_u32_le(img, at).ok().map(|v| v as usize),
                read_u32_le(img, at + 4).ok().map(u64::from),
                read_u32_le(img, at + 8).ok().map(u64::from),
                read_u16_le(img, at + 14).ok(),
            )
        };
        if let (Some(name_off), Some(val), Some(sz), Some(shndx)) = parsed {
            if shndx != 0 {
                if let Some(name) = read_latin1_cstr(img, dt.strtab.saturating_add(name_off)) {
                    out.insert(name, (val, sz));
                }
            }
        }
    }
    out
}

/// Categorize a mangled/C symbol into an SDK area (`nn::os`, `nvn`, `other C++`, `C / libc`).
pub fn area(sym: &str) -> String {
    static NN_RE: OnceLock<Regex> = OnceLock::new();
    if let Some(re) = NN_RE
        .get_or_init(|| match Regex::new(r"^_ZN(?:K)?2nn(\d+)(\w+)") {
            Ok(r) => r,
            Err(_) => unreachable!(),
        })
        .captures(sym)
    {
        if let (Some(len_m), Some(rest_m)) = (re.get(1), re.get(2)) {
            if let Ok(n) = len_m.as_str().parse::<usize>() {
                let prefix: String = rest_m.as_str().chars().take(n).collect();
                return format!("nn::{prefix}");
            }
        }
    }
    if sym.starts_with("nvn") {
        return "nvn".to_owned();
    }
    if sym.starts_with("_Z") {
        return "other C++".to_owned();
    }
    "C / libc".to_owned()
}

/// Scan Polar's host C/Obj-C sources (`dm/host/*.c`, `dm/gfx/*.c`, `dm/gfx/nvn/*.c`,
/// `dm/gfx/vk/*.m`) for HLE hook symbol names (matching `nso_syms.py::host_hooks`).
pub fn host_hooks(host_dir: impl AsRef<Path>, forced: bool) -> BTreeSet<String> {
    let host = host_dir.as_ref();
    let mut hooks = BTreeSet::new();

    let hle_re = Regex::new(r#"\bHLE\(\s*"([^"]+)""#).ok();
    let hle_force_re = Regex::new(r#"\bHLE_FORCE(?:_DIRECT|_ALIAS)?\(\s*"([^"]+)""#).ok();
    let libc_re = Regex::new(r"\bL\((\w+)\)").ok();
    let vk_re = Regex::new(r"(?m)^VKB?\((vk\w+),").ok();

    let c_dirs = [
        host.to_path_buf(),
        host.join("../gfx"),
        host.join("../gfx/nvn"),
    ];
    for dir in c_dirs {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("c") {
                continue;
            }
            let Ok(text) = fs::read_to_string(&p) else {
                continue;
            };
            if let Some(re) = &hle_re {
                for cap in re.captures_iter(&text) {
                    if let Some(m) = cap.get(1) {
                        hooks.insert(m.as_str().to_owned());
                    }
                }
            }
            if forced {
                if let Some(re) = &hle_force_re {
                    for cap in re.captures_iter(&text) {
                        if let Some(m) = cap.get(1) {
                            hooks.insert(m.as_str().to_owned());
                        }
                    }
                }
            }
            if p.file_name().and_then(|n| n.to_str()) == Some("hle_table.c") {
                if let Some(re) = &libc_re {
                    for cap in re.captures_iter(&text) {
                        if let Some(m) = cap.get(1) {
                            hooks.insert(m.as_str().to_owned());
                        }
                    }
                }
            }
        }
    }

    if let Ok(rd) = fs::read_dir(host.join("../gfx/vk")) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("m") {
                continue;
            }
            let Ok(text) = fs::read_to_string(&p) else {
                continue;
            };
            if let Some(re) = &vk_re {
                for cap in re.captures_iter(&text) {
                    if let Some(m) = cap.get(1) {
                        hooks.insert(m.as_str().to_owned());
                    }
                }
            }
        }
    }

    hooks
}

fn read_u16_le(b: &[u8], off: usize) -> Result<u16> {
    let s = b
        .get(off..off + 2)
        .ok_or_else(|| PolarError::InvalidInput("truncated u16".to_owned()))?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32_le(b: &[u8], off: usize) -> Result<u32> {
    let s = b
        .get(off..off + 4)
        .ok_or_else(|| PolarError::InvalidInput("truncated u32".to_owned()))?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_i32_le(b: &[u8], off: usize) -> Result<i32> {
    let s = b
        .get(off..off + 4)
        .ok_or_else(|| PolarError::InvalidInput("truncated i32".to_owned()))?;
    Ok(i32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_u64_le(b: &[u8], off: usize) -> Result<u64> {
    let s = b
        .get(off..off + 8)
        .ok_or_else(|| PolarError::InvalidInput("truncated u64".to_owned()))?;
    Ok(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

fn read_i64_le(b: &[u8], off: usize) -> Result<i64> {
    let s = b
        .get(off..off + 8)
        .ok_or_else(|| PolarError::InvalidInput("truncated i64".to_owned()))?;
    Ok(i64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_elf64_mod0_dynsyms_and_defined() {
        let mut img = vec![0u8; 0x300];
        // mod0 offset at +4 -> 0x40
        img[4..8].copy_from_slice(&0x40u32.to_le_bytes());
        img[0x40..0x44].copy_from_slice(b"MOD0");
        // dyn offset relative to mod0 = +0x40 -> 0x80
        img[0x44..0x48].copy_from_slice(&0x40i32.to_le_bytes());

        // Dynamic table at 0x80: DT_STRTAB(5)=0x200, DT_SYMTAB(6)=0x100, DT_HASH(4)=0x180, DT_NULL(0)
        let write_dyn = |buf: &mut [u8], idx: usize, tag: i64, val: u64| {
            let at = 0x80 + idx * 16;
            buf[at..at + 8].copy_from_slice(&tag.to_le_bytes());
            buf[at + 8..at + 16].copy_from_slice(&val.to_le_bytes());
        };
        write_dyn(&mut img, 0, 5, 0x200);
        write_dyn(&mut img, 1, 6, 0x100);
        write_dyn(&mut img, 2, 4, 0x180);
        write_dyn(&mut img, 3, 0, 0);

        // Hash table at 0x180: nbucket=1, nchain=3 (indices 0, 1, 2)
        img[0x180..0x184].copy_from_slice(&1u32.to_le_bytes());
        img[0x184..0x188].copy_from_slice(&3u32.to_le_bytes());

        // String table at 0x200: "\0nvnBootstrapLoader\0_ZN2nn2os17SetMemoryHeapSizeEm\0"
        let strs = b"\0nvnBootstrapLoader\0_ZN2nn2os17SetMemoryHeapSizeEm\0";
        img[0x200..0x200 + strs.len()].copy_from_slice(strs);

        // Symbol 1 (undefined import, bind=1): name=1
        let s1 = 0x100 + 24;
        img[s1..s1 + 4].copy_from_slice(&1u32.to_le_bytes());
        img[s1 + 4] = 1 << 4;
        img[s1 + 6..s1 + 8].copy_from_slice(&0u16.to_le_bytes());

        // Symbol 2 (defined export, bind=1, value=0x1234, size=0x40): name=20
        let s2 = 0x100 + 48;
        img[s2..s2 + 4].copy_from_slice(&20u32.to_le_bytes());
        img[s2 + 4] = 1 << 4;
        img[s2 + 6..s2 + 8].copy_from_slice(&1u16.to_le_bytes());
        img[s2 + 8..s2 + 16].copy_from_slice(&0x1234u64.to_le_bytes());
        img[s2 + 16..s2 + 24].copy_from_slice(&0x40u64.to_le_bytes());

        let syms = dynsyms(&img).unwrap();
        assert_eq!(syms.len(), 2);
        assert_eq!(syms[0].name, "nvnBootstrapLoader");
        assert!(!syms[0].defined);
        assert_eq!(syms[1].name, "_ZN2nn2os17SetMemoryHeapSizeEm");
        assert!(syms[1].defined);
        assert_eq!(area(&syms[0].name), "nvn");
        assert_eq!(area(&syms[1].name), "nn::os");

        let def = defined(&img);
        assert_eq!(
            def.get("_ZN2nn2os17SetMemoryHeapSizeEm"),
            Some(&(0x1234, 0x40))
        );
    }
}
