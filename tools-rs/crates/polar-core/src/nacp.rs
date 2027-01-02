//! Switch `control.nacp` parser (port of `dm/tools/nacp.py`).

use std::fs;
use std::io::Read;
use std::path::Path;

use flate2::read::DeflateDecoder;

/// NACP languages in `SupportedLanguageFlag` bit order (and title entry order).
pub const LANGUAGES: &[(&str, &str)] = &[
    ("en-US", "American English"),
    ("en-GB", "British English"),
    ("ja", "Japanese"),
    ("fr", "French"),
    ("de", "German"),
    ("es-419", "Latin American Spanish"),
    ("es", "Spanish"),
    ("it", "Italian"),
    ("nl", "Dutch"),
    ("fr-CA", "Canadian French"),
    ("pt", "Portuguese"),
    ("ru", "Russian"),
    ("ko", "Korean"),
    ("zh-Hant", "Traditional Chinese"),
    ("zh-Hans", "Simplified Chinese"),
    ("pt-BR", "Brazilian Portuguese"),
];

const TITLE_AREA_LEN: usize = 0x3000;
const COMPRESSED_TITLE_AREA_LEN: usize = 0x6000;
const ENTRY_SIZE: usize = 0x300;
const NAME_SIZE: usize = 0x200;
const PUBLISHER_OFFSET: usize = 0x200;
const PUBLISHER_SIZE: usize = 0x100;
const LANG_FLAG_OFFSET: usize = 0x302C;
const VERSION_OFFSET: usize = 0x3060;
const VERSION_LEN: usize = 0x10;

fn extract_title_bytes(bytes: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    if bytes.len() >= 2 {
        let comp_len = usize::from(u16::from_le_bytes([bytes[0], bytes[1]]));
        let end = 2usize.saturating_add(comp_len).min(bytes.len());
        if comp_len > 0 && end > 2 {
            let mut decoder = DeflateDecoder::new(&bytes[2..end]);
            let mut out = Vec::new();
            let mut limited = (&mut decoder).take((COMPRESSED_TITLE_AREA_LEN + 1) as u64);
            if limited.read_to_end(&mut out).is_ok() && out.len() == COMPRESSED_TITLE_AREA_LEN {
                return std::borrow::Cow::Owned(out);
            }
        }
    }
    let slice_len = bytes.len().min(TITLE_AREA_LEN);
    std::borrow::Cow::Borrowed(&bytes[..slice_len])
}

fn cstr_slice(buf: &[u8]) -> &[u8] {
    match buf.iter().position(|&b| b == 0) {
        Some(pos) => &buf[..pos],
        None => buf,
    }
}

/// Python `str.isprintable()` approximation sufficient for NACP titles:
/// rejects control characters (including `\t`, `\n`, `\r`, C0/C1) and surrogates,
/// while allowing spaces and printable Unicode characters.
fn is_printable(s: &str) -> bool {
    s.chars().all(|c| !c.is_control())
}

fn parse_title_field(bytes: &[u8], at: usize, size: usize) -> String {
    let table = extract_title_bytes(bytes);
    let count = table.len() / ENTRY_SIZE;
    for i in 0..count {
        let entry = &table[i * ENTRY_SIZE..(i + 1) * ENTRY_SIZE];
        if cstr_slice(&entry[..NAME_SIZE]).is_empty() {
            continue;
        }
        let field = cstr_slice(&entry[at..at + size]);
        let Ok(text) = std::str::from_utf8(field) else {
            return String::new();
        };
        return if is_printable(text) {
            text.to_owned()
        } else {
            String::new()
        };
    }
    String::new()
}

/// Parse the game name from raw `control.nacp` bytes.
pub fn name_from_bytes(bytes: &[u8]) -> String {
    parse_title_field(bytes, 0, NAME_SIZE)
}

/// Parse the publisher from raw `control.nacp` bytes.
pub fn publisher_from_bytes(bytes: &[u8]) -> String {
    parse_title_field(bytes, PUBLISHER_OFFSET, PUBLISHER_SIZE)
}

/// Parse the display version (up to three dot-separated integers) from raw `control.nacp` bytes.
pub fn version_from_bytes(bytes: &[u8]) -> String {
    if bytes.len() <= VERSION_OFFSET {
        return String::new();
    }
    let end = (VERSION_OFFSET + VERSION_LEN).min(bytes.len());
    let slice = &bytes[VERSION_OFFSET..end];
    match_leading_version(slice)
}

fn match_leading_version(slice: &[u8]) -> String {
    let mut i = 0usize;
    let first_start = i;
    while i < slice.len() && slice[i].is_ascii_digit() {
        i += 1;
    }
    if i == first_start {
        return String::new();
    }
    let mut parts = 1usize;
    while parts < 3 && i < slice.len() && slice[i] == b'.' {
        let dot = i;
        i += 1;
        let digit_start = i;
        while i < slice.len() && slice[i].is_ascii_digit() {
            i += 1;
        }
        if i == digit_start {
            i = dot;
            break;
        }
        parts += 1;
    }
    String::from_utf8_lossy(&slice[..i]).into_owned()
}

/// Parse supported language codes from raw `control.nacp` bytes.
pub fn languages_from_bytes(bytes: &[u8]) -> Vec<&'static str> {
    if bytes.len() < LANG_FLAG_OFFSET + 4 {
        return Vec::new();
    }
    let flags = u32::from_le_bytes([
        bytes[LANG_FLAG_OFFSET],
        bytes[LANG_FLAG_OFFSET + 1],
        bytes[LANG_FLAG_OFFSET + 2],
        bytes[LANG_FLAG_OFFSET + 3],
    ]);
    LANGUAGES
        .iter()
        .enumerate()
        .filter_map(|(i, &(code, _))| {
            if ((flags >> i) & 1) != 0 {
                Some(code)
            } else {
                None
            }
        })
        .collect()
}

/// Read the game name from a `control.nacp` file path; returns empty string when unreadable.
pub fn name(path: impl AsRef<Path>) -> String {
    fs::read(path.as_ref())
        .map(|b| name_from_bytes(&b))
        .unwrap_or_default()
}

/// Read the publisher from a `control.nacp` file path; returns empty string when unreadable.
pub fn publisher(path: impl AsRef<Path>) -> String {
    fs::read(path.as_ref())
        .map(|b| publisher_from_bytes(&b))
        .unwrap_or_default()
}

/// Read the display version from a `control.nacp` file path; returns empty string when unreadable.
pub fn version(path: impl AsRef<Path>) -> String {
    fs::read(path.as_ref())
        .map(|b| version_from_bytes(&b))
        .unwrap_or_default()
}

/// Read supported language codes from a `control.nacp` file path; returns empty vec when unreadable.
pub fn languages(path: impl AsRef<Path>) -> Vec<&'static str> {
    fs::read(path.as_ref())
        .map(|b| languages_from_bytes(&b))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::DeflateEncoder;
    use flate2::Compression;
    use std::io::Write;

    #[test]
    fn parses_uncompressed_nacp_fields() {
        let mut buf = vec![0u8; 0x4000];
        // Leave slot 0 empty, put name + publisher in slot 1 (en-GB).
        let off = ENTRY_SIZE;
        buf[off..off + 12].copy_from_slice(b"Octopath 0\0\0");
        buf[off + PUBLISHER_OFFSET..off + PUBLISHER_OFFSET + 11].copy_from_slice(b"Square Enix");
        // SupportedLanguageFlag: en-US (bit 0) + ja (bit 2)
        buf[LANG_FLAG_OFFSET..LANG_FLAG_OFFSET + 4].copy_from_slice(&0b101u32.to_le_bytes());
        // Display version: "1.0.5.99" -> truncated to "1.0.5"
        buf[VERSION_OFFSET..VERSION_OFFSET + 8].copy_from_slice(b"1.0.5.99");

        assert_eq!(name_from_bytes(&buf), "Octopath 0");
        assert_eq!(publisher_from_bytes(&buf), "Square Enix");
        assert_eq!(version_from_bytes(&buf), "1.0.5");
        assert_eq!(languages_from_bytes(&buf), vec!["en-US", "ja"]);
    }

    #[test]
    fn parses_deflate_compressed_title_area() {
        let mut raw_titles = vec![0u8; COMPRESSED_TITLE_AREA_LEN];
        raw_titles[..9].copy_from_slice(b"Mario 1.2");
        raw_titles[PUBLISHER_OFFSET..PUBLISHER_OFFSET + 8].copy_from_slice(b"Nintendo");

        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&raw_titles).unwrap();
        let compressed = enc.finish().unwrap();

        let mut buf = vec![0u8; 0x4000];
        buf[0..2].copy_from_slice(&(compressed.len() as u16).to_le_bytes());
        buf[2..2 + compressed.len()].copy_from_slice(&compressed);

        assert_eq!(name_from_bytes(&buf), "Mario 1.2");
        assert_eq!(publisher_from_bytes(&buf), "Nintendo");
    }

    #[test]
    fn handles_missing_and_non_printable_gracefully() {
        assert_eq!(name_from_bytes(&[]), "");
        assert_eq!(version_from_bytes(&[]), "");
        assert!(languages_from_bytes(&[0u8; 0x100]).is_empty());

        let mut buf = vec![0u8; 0x4000];
        buf[..5].copy_from_slice(b"Bad\x07!");
        assert_eq!(name_from_bytes(&buf), "");
    }
}
