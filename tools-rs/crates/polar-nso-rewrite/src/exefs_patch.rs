//! ExeFS code patches of mods (IPS, IPS32, IPSwitch `.pchtxt`) applied before rewriting
//! (port of `dm/tools/exefs_patch.py`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use polar_core::{PolarError, Result};

use crate::capstone::Arm64Disasm;

/// NSO header size: IPS and `.pchtxt` offsets count from byte 0 of the NSO file.
pub const HEADER: usize = 0x100;

const MODULE_FIXED: &[&str] = &["main", "main.npdm", "sdk", "rtld"];
const TERMINAL: &[&str] = &[
    "b", "br", "braa", "brab", "braaz", "brabz", "ret", "retaa", "retab", "brk", "udf", "eret",
    "hlt",
];

/// One parsed ExeFS patch file matching a module build ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExefsPatchFile {
    pub path: String,
    pub fnv64: String,
    pub records: Vec<(usize, Vec<u8>)>,
}

/// True if `name` is a Horizon ExeFS module binary filename (`main`, `main.npdm`, `sdk`, `rtld`, `subsdk<N>`).
pub fn is_module_file(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    if MODULE_FIXED.contains(&low.as_str()) {
        return true;
    }
    if let Some(rest) = low.strip_prefix("subsdk") {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    }
    false
}

fn is_hex_bid(s: &str) -> bool {
    s.len() >= 16 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Return `[(image_offset, bytes)]` for an IPS or IPS32 payload, or `None` if malformed/truncated.
pub fn parse_ips(d: &[u8]) -> Option<Vec<(usize, Vec<u8>)>> {
    let (w, mut i) = if d.starts_with(b"IPS32") {
        (4usize, 5usize)
    } else if d.starts_with(b"PATCH") {
        (3usize, 5usize)
    } else {
        return None;
    };
    let mut out = Vec::new();
    loop {
        if i + w > d.len() {
            return None;
        }
        if (w == 3 && &d[i..i + 3] == b"EOF") || (w == 4 && &d[i..i + 4] == b"EEOF") {
            return Some(out);
        }
        let mut off = 0usize;
        for &b in &d[i..i + w] {
            off = (off << 8) | usize::from(b);
        }
        i += w;
        if i + 2 > d.len() {
            return None;
        }
        let n = usize::from(u16::from_be_bytes([d[i], d[i + 1]]));
        i += 2;
        let payload = if n != 0 {
            if i + n > d.len() {
                return None;
            }
            let b = d[i..i + n].to_vec();
            i += n;
            b
        } else {
            if i + 3 > d.len() {
                return None;
            }
            let rle_len = usize::from(u16::from_be_bytes([d[i], d[i + 1]]));
            let val = d[i + 2];
            i += 3;
            vec![val; rle_len]
        };
        if off >= HEADER && !payload.is_empty() {
            out.push((off - HEADER, payload));
        }
    }
}

fn parse_py_int(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    let v = if let Some(h) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
        i64::from_str_radix(h, 16).ok()?
    } else if let Some(b) = rest.strip_prefix("0b").or_else(|| rest.strip_prefix("0B")) {
        i64::from_str_radix(b, 2).ok()?
    } else if let Some(o) = rest.strip_prefix("0o").or_else(|| rest.strip_prefix("0O")) {
        i64::from_str_radix(o, 8).ok()?
    } else {
        rest.parse::<i64>().ok()?
    };
    Some(if neg { -v } else { v })
}

fn decode_hex_bytes(hex: &str) -> Option<Vec<u8>> {
    if (hex.len() & 1) != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    let bytes = hex.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let hi = (bytes[i] as char).to_digit(16)?;
        let lo = (bytes[i + 1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
        i += 2;
    }
    Some(out)
}

/// `(image_offset, patch_bytes)` record inside an ExeFS patch.
pub type PatchRecord = (usize, Vec<u8>);

/// Return `(build_id, Some(records))` for a `.pchtxt` file, or `(build_id, None)` on syntax error.
pub fn parse_pchtxt(text: &str) -> (String, Option<Vec<PatchRecord>>) {
    let mut shift: i64 = 0;
    let mut le = false;
    let mut on = false;
    let mut bid = String::new();
    let mut out = Vec::new();

    for raw in text.split('\n') {
        let line = raw.trim_matches(|c| matches!(c, ' ' | '\t' | '\r'));
        if line.is_empty() || line.starts_with("//") || line.starts_with('#') {
            continue;
        }
        if line.starts_with('@') {
            let head = line.split("//").next().unwrap_or("").trim();
            let parts: Vec<&str> = head.split_whitespace().collect();
            let Some(&cmd_raw) = parts.first() else {
                continue;
            };
            let cmd = cmd_raw.to_ascii_lowercase();
            if cmd == "@stop" {
                break;
            }
            if cmd.starts_with("@nsobid-") {
                let raw_bid = head.get(8..).unwrap_or("").trim();
                if raw_bid.is_empty() || !raw_bid.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return (String::new(), None);
                }
                bid = raw_bid.to_owned();
            } else if cmd == "@flag" {
                if parts.len() >= 2 && parts[1].eq_ignore_ascii_case("offset_shift") {
                    if parts.len() != 3 {
                        return (bid, None);
                    }
                    let Some(v) = parse_py_int(parts[2]) else {
                        return (bid, None);
                    };
                    shift = v;
                }
            } else if cmd == "@little-endian" {
                le = true;
            } else if cmd == "@big-endian" {
                le = false;
            } else if cmd == "@enabled" {
                on = true;
            } else if cmd == "@disabled" {
                on = false;
            }
            continue;
        }
        if !on {
            continue;
        }
        // Parse "<hex offset> <rest>"
        let split_idx = line.find([' ', '\t']);
        let Some(idx) = split_idx else {
            return (bid, None);
        };
        let off_str = &line[..idx];
        if off_str.is_empty() || !off_str.bytes().all(|b| b.is_ascii_hexdigit()) {
            return (bid, None);
        }
        let Ok(off) = i64::from_str_radix(off_str, 16) else {
            return (bid, None);
        };
        let rest = line[idx..].trim_start_matches([' ', '\t']);
        if rest.is_empty() {
            return (bid, None);
        }
        let b = if let Some(after_quote) = rest.strip_prefix('"') {
            let mut buf = Vec::new();
            let chars: Vec<char> = after_quote.chars().collect();
            let mut k = 0usize;
            while k < chars.len() && chars[k] != '"' {
                let mut c = chars[k];
                if c == '\\' && k + 1 < chars.len() {
                    k += 1;
                    c = match chars[k] {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        '0' => '\0',
                        other => other,
                    };
                }
                let code = c as u32;
                if code > 0xFF {
                    return (bid, None);
                }
                buf.push(code as u8);
                k += 1;
            }
            if k >= chars.len() {
                return (bid, None);
            }
            let tail: String = chars[k + 1..].iter().collect();
            let tail = tail.trim_matches(|c| matches!(c, ' ' | '\t'));
            if !tail.is_empty() && !tail.starts_with("//") {
                return (bid, None);
            }
            buf
        } else {
            let without_comment = rest.split("//").next().unwrap_or("");
            let hex_part = without_comment.trim_end_matches([' ', '\t']);
            if hex_part.is_empty() || !hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
                return (bid, None);
            }
            let Some(mut bytes) = decode_hex_bytes(hex_part) else {
                return (bid, None);
            };
            if le {
                bytes.reverse();
            }
            bytes
        };
        let at = off + shift - HEADER as i64;
        if at >= 0 && !b.is_empty() {
            out.push((at as usize, b));
        }
    }

    (bid, Some(out))
}

/// True when `file_hex` (at least 16 hex digits) matches `module_hex` as a case-insensitive prefix.
pub fn bid_match(file_hex: &str, module_hex: &str) -> bool {
    if !is_hex_bid(file_hex) || !is_hex_bid(module_hex) {
        return false;
    }
    let n = file_hex.len().min(module_hex.len());
    file_hex[..n].eq_ignore_ascii_case(&module_hex[..n])
}

/// 64-bit FNV-1a hex digest matching `exefs_patch.fnv64`.
pub fn fnv64(d: &[u8]) -> String {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for &c in d {
        h = (h ^ u64::from(c)).wrapping_mul(0x0100_0000_01B3);
    }
    format!("{h:016x}")
}

/// Split a colon-separated `DM_EXEFS_PATCHES` value into non-empty folder paths.
pub fn split_dirs(spec: Option<&str>) -> Vec<String> {
    spec.unwrap_or("")
        .split(':')
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

/// Short patch label for `<module>.exefs.tsv` and logs (relative POSIX path under configured root).
pub fn display_name(path: &str, dirs: &[String]) -> String {
    let resolved_p = fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path));
    for d in dirs {
        let resolved_d = fs::canonicalize(d).unwrap_or_else(|_| PathBuf::from(d));
        if let Ok(rel) = resolved_p.strip_prefix(&resolved_d) {
            return rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
        }
    }
    Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_owned())
}

fn walk_sorted_dir(cur: &Path, out: &mut Vec<(PathBuf, Vec<String>, Vec<String>)>) -> Result<()> {
    let mut subdirs = Vec::new();
    let mut files = Vec::new();
    let rd = fs::read_dir(cur).map_err(|e| PolarError::io(cur.display().to_string(), e))?;
    for entry in rd {
        let entry = entry.map_err(|e| PolarError::io(cur.display().to_string(), e))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let p = entry.path();
        if p.is_dir() {
            subdirs.push(name);
        } else {
            files.push(name);
        }
    }
    subdirs.sort();
    files.sort();
    let sub_clone = subdirs.clone();
    out.push((cur.to_path_buf(), subdirs, files));
    for sub in sub_clone {
        walk_sorted_dir(&cur.join(&sub), out)?;
    }
    Ok(())
}

/// Return `(patch_files, folder_entries)` for build cache keys across `DM_EXEFS_PATCHES` folders.
pub fn folder_fingerprint_inputs(spec: Option<&str>) -> (Vec<PathBuf>, Vec<(String, Vec<String>)>) {
    let mut files = Vec::new();
    let mut entries = Vec::new();
    for d in split_dirs(spec) {
        let root = PathBuf::from(&d);
        if !root.is_dir() {
            entries.push((d, Vec::new()));
            continue;
        }
        let mut walked = Vec::new();
        if walk_sorted_dir(&root, &mut walked).is_err() {
            entries.push((d, Vec::new()));
            continue;
        }
        for (cur, subdirs, visible_files) in walked {
            let key = if cur == root {
                d.clone()
            } else {
                let rel = cur.strip_prefix(&root).unwrap_or(&cur);
                let rel_posix = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                format!("{d}/{rel_posix}")
            };
            let mut combined = subdirs;
            combined.extend(visible_files.iter().cloned());
            entries.push((key, combined));
            for n in visible_files {
                let low = n.to_ascii_lowercase();
                if low.ends_with(".pchtxt") || low.ends_with(".ips") {
                    let p = cur.join(&n);
                    if p.is_file() {
                        files.push(p);
                    }
                }
            }
        }
    }
    (files, entries)
}

/// Discover and parse all ExeFS patch files matching `module_bid` across `dirs`.
pub fn files_for(dirs: &[String], module_bid: &str) -> Result<Vec<ExefsPatchFile>> {
    let mut found = Vec::new();
    for d in dirs {
        let root = Path::new(d);
        if !root.is_dir() {
            return Err(PolarError::InvalidInput(format!(
                "{d}: no such ExeFS patch folder"
            )));
        }
        let mut walked = Vec::new();
        walk_sorted_dir(root, &mut walked)?;
        for (cur, _subdirs, visible_files) in walked {
            if let Some(mod_name) = visible_files.iter().find(|n| is_module_file(n)) {
                return Err(PolarError::InvalidInput(format!(
                    "{}: holds a module ({mod_name}); ExeFS code patches alongside a module binary cannot be baked safely",
                    cur.display()
                )));
            }
            for n in visible_files {
                let low = n.to_ascii_lowercase();
                if !low.ends_with(".pchtxt") && !low.ends_with(".ips") {
                    continue;
                }
                let p = cur.join(&n);
                if !p.is_file() {
                    continue;
                }
                let data = fs::read(&p).map_err(|e| PolarError::io(p.display().to_string(), e))?;
                let p_str = p.to_string_lossy().into_owned();
                let recs = if low.ends_with(".pchtxt") {
                    let text = String::from_utf8_lossy(&data);
                    let (bid, maybe_recs) = parse_pchtxt(&text);
                    if !bid_match(&bid, module_bid) {
                        continue;
                    }
                    maybe_recs.ok_or_else(|| {
                        PolarError::InvalidInput(format!("{p_str}: malformed pchtxt patch file"))
                    })?
                } else {
                    let stem = &n[..n.len() - 4];
                    if !is_hex_bid(stem) {
                        return Err(PolarError::InvalidInput(format!(
                            "{p_str}: IPS filename must be a hex build ID (at least 16 hex digits)"
                        )));
                    }
                    if !bid_match(stem, module_bid) {
                        continue;
                    }
                    parse_ips(&data).ok_or_else(|| {
                        PolarError::InvalidInput(format!("{p_str}: malformed IPS/IPS32 patch file"))
                    })?
                };
                found.push(ExefsPatchFile {
                    path: p_str,
                    fnv64: fnv64(&data),
                    records: recs,
                });
            }
        }
    }
    Ok(found)
}

/// Validate all patch files whole and apply their records to `img[..image_len]` (fail-closed).
pub fn apply(
    img: &mut [u8],
    image_len: usize,
    files: &[ExefsPatchFile],
) -> Result<BTreeSet<usize>> {
    let mut written: BTreeMap<usize, (u8, &str)> = BTreeMap::new();
    for f in files {
        for (off, bytes) in &f.records {
            if off.checked_add(bytes.len()).is_none_or(|e| e > image_len) || image_len > img.len() {
                return Err(PolarError::InvalidInput(format!(
                    "{}: writes +{off:#x}..+{:#x}, past the module image ({image_len:#x})",
                    f.path,
                    off + bytes.len()
                )));
            }
            for (k, &v) in bytes.iter().enumerate() {
                let pos = off + k;
                if let Some(&(prev_v, prev_path)) = written.get(&pos) {
                    if prev_v != v {
                        return Err(PolarError::InvalidInput(format!(
                            "{}: writes +{pos:#x}, which {prev_path} already patched differently",
                            f.path
                        )));
                    }
                }
                written.insert(pos, (v, &f.path));
            }
        }
    }
    for f in files {
        for (off, bytes) in &f.records {
            img[*off..*off + bytes.len()].copy_from_slice(bytes);
        }
    }
    Ok(written.keys().copied().collect())
}

#[inline]
fn rd32(img: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([img[off], img[off + 1], img[off + 2], img[off + 3]])
}

fn is_prologue_seed(img: &[u8], pw: &BTreeSet<usize>, a: usize) -> bool {
    let w = rd32(img, a);
    if matches!(w, 0xD503_237F | 0xD503_233F | 0xD503_245F | 0xD503_24DF) {
        return true;
    }
    if (w & 0xFFE0_7FFF) == 0xA9A0_7BFD {
        return true;
    }
    if (w & 0xFF80_03FF) == 0xD100_03FF {
        let mut step = 4usize;
        while step < 28 {
            let nxt = a + step;
            if !pw.contains(&nxt) {
                break;
            }
            if (rd32(img, nxt) & 0xFFC0_7FFF) == 0xA900_7BFD {
                return true;
            }
            step += 4;
        }
    }
    false
}

/// Classify patched 4-byte words in `[0, text_end)` into `(code_offsets, data_offsets)`.
pub fn code_words(
    img: &[u8],
    orig: &[u8],
    written: &BTreeSet<usize>,
    text_end: usize,
    md: &mut Arm64Disasm,
) -> (BTreeSet<usize>, BTreeSet<usize>) {
    let pw: BTreeSet<usize> = written
        .iter()
        .map(|&a| a & !3)
        .filter(|&a| a + 4 <= text_end && a + 4 <= img.len() && a + 4 <= orig.len())
        .collect();
    let mut todo: Vec<usize> = pw
        .iter()
        .copied()
        .filter(|&a| !matches!(rd32(orig, a), 0 | 0xD503_201F))
        .collect();
    for &a in &pw {
        if is_prologue_seed(img, &pw, a) {
            todo.push(a);
        }
    }
    let mut code = BTreeSet::new();
    while let Some(a) = todo.pop() {
        if code.contains(&a) || !pw.contains(&a) {
            continue;
        }
        let w = rd32(img, a);
        let decoded = md.with_word_lite(w, a as u64, |m, op_str| {
            let is_br =
                matches!(m, "b" | "bl" | "cbz" | "cbnz" | "tbz" | "tbnz") || m.starts_with("b.");
            let target = if is_br {
                op_str.rsplit_once('#').and_then(|(_, hex)| {
                    let s = hex
                        .strip_prefix("0x")
                        .or_else(|| hex.strip_prefix("0X"))
                        .unwrap_or(hex);
                    usize::from_str_radix(s, 16).ok()
                })
            } else {
                None
            };
            let is_term = TERMINAL.contains(&m);
            (target, is_term)
        });
        let Some((target, is_term)) = decoded else {
            continue;
        };
        code.insert(a);
        if let Some(t) = target {
            todo.push(t);
        }
        if !is_term {
            todo.push(a + 4);
        }
    }
    let data: BTreeSet<usize> = pw.difference(&code).copied().collect();
    (code, data)
}

/// Return sorted, merged `[(start, end)]` byte ranges covering 4-byte word offsets.
pub fn data_ranges(words: &BTreeSet<usize>) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for &a in words {
        if let Some(last) = out.last_mut() {
            if last.1 == a {
                last.1 = a + 4;
                continue;
            }
        }
        out.push((a, a + 4));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ips_and_pchtxt() {
        let d = b"PATCH\x00\x01\x10\x00\x02\xAA\xBB\x00\x01\x20\x00\x00\x00\x03\xCC\x00\x00\x10\x00\x01\xDDEOF";
        assert_eq!(
            parse_ips(d),
            Some(vec![(0x10, vec![0xAA, 0xBB]), (0x20, vec![0xCC; 3])])
        );
        assert_eq!(parse_ips(b"PATCH\x00\x01"), None);
        assert_eq!(
            parse_ips(b"IPS32\x00\x00\x01\x04\x00\x01\x11EEOF"),
            Some(vec![(4, vec![0x11])])
        );

        let bid = "11223344556677889900AABBCCDDEEFF11223344";
        let t = format!(
            "@nsobid-{bid}\n@flag offset_shift 0x100\n// c\n# c\n00000004 DEADBEEF\n@enabled_foo\n00000008 DEADBEEF\n@enabled\n00000010 AABB\n@little-endian\n00000020 11223344 // t\r\n00000030 \"a\\n\\\"b\" // str\n@disabled\n00000040 FF\n@stop\n@enabled\n00000050 EE\n"
        );
        let (got_bid, recs) = parse_pchtxt(&t);
        assert_eq!(got_bid, bid);
        assert_eq!(
            recs,
            Some(vec![
                (0x10, vec![0xAA, 0xBB]),
                (0x20, vec![0x44, 0x33, 0x22, 0x11]),
                (0x30, b"a\n\"b".to_vec()),
            ])
        );
        assert_eq!(fnv64(b""), "cbf29ce484222325");
    }
}
