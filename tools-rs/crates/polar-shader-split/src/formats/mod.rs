//! Shader container and archive extractors (port of `dm/gfx/tools/shader_split.py` format readers).

pub mod archives;
pub mod engines;
pub mod glslc;
pub mod nintendo;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::sync::Arc;

use flate2::read::{DeflateDecoder, ZlibDecoder};
use polar_containers::oodle_bridge::OodleBridge;
use polar_containers::unityfs::TypeTreeMap;
use polar_core::cancel::CancelToken;
use polar_core::env::EnvOverlay;
use polar_core::log::LogSink;
use polar_core::{PolarError, Result};

use crate::key::KeySkip;

pub const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
pub const LZ4_FRAME_MAGIC: [u8; 4] = [0x04, 0x22, 0x4d, 0x18];

/// Per-scan runtime context replacing Python's module globals (`COMMON`, `TREES`, `ZDICTS`,
/// `KEY_SKIP`, `KEEP`, `_OODLE`, `BAHS_VAR`).
pub struct ScanContext {
    pub env: EnvOverlay,
    pub log: LogSink,
    pub cancel: CancelToken,
    pub key_skip: KeySkip,
    pub keep: Option<HashSet<String>>,
    pub zdicts: HashMap<u32, Vec<u8>>,
    pub unity_common: Option<Arc<BTreeMap<u32, String>>>,
    pub unity_trees: TypeTreeMap,
    pub oodle: OodleBridge,
    pub large_file_bytes: usize,
    pub spool_bytes: usize,
}

impl ScanContext {
    pub fn new(env: EnvOverlay, log: LogSink, cancel: CancelToken) -> Self {
        let large_file_bytes = env
            .get_usize("DM_SPLIT_LARGE", 256 << 20)
            .unwrap_or(256 << 20);
        let oodle = OodleBridge::new(env.clone());
        Self {
            env,
            log,
            cancel,
            key_skip: KeySkip::default(),
            keep: None,
            zdicts: HashMap::new(),
            unity_common: None,
            unity_trees: TypeTreeMap::new(),
            oodle,
            large_file_bytes,
            spool_bytes: 32 << 20,
        }
    }

    pub fn with_key_skip(mut self, skip: KeySkip) -> Self {
        self.key_skip = skip;
        self
    }

    pub fn with_keep(mut self, keep: Option<HashSet<String>>) -> Self {
        self.keep = keep;
        self
    }
}

/// Decompress a standard Zstandard stream.
pub fn zstd_decompress(data: &[u8], where_label: &str) -> Result<Vec<u8>> {
    zstd::stream::decode_all(data)
        .map_err(|e| PolarError::InvalidInput(format!("{where_label}: invalid zstd frame ({e})")))
}

/// Decompress a Zstandard stream using a raw dictionary blob.
pub fn zstd_decompress_with_dict(data: &[u8], dict: &[u8], where_label: &str) -> Result<Vec<u8>> {
    let mut dec = zstd::stream::read::Decoder::with_dictionary(data, dict)
        .map_err(|e| PolarError::InvalidInput(format!("{where_label}: invalid zstd dict ({e})")))?;
    let mut out = Vec::new();
    dec.read_to_end(&mut out).map_err(|e| {
        PolarError::InvalidInput(format!("{where_label}: invalid zstd frame ({e})"))
    })?;
    Ok(out)
}

/// Decompress a Zstandard frame expecting an exact raw byte count, failing if trailing bytes remain
/// or decoded length differs.
pub fn zstd_decompress_exact(data: &[u8], expected: usize, where_label: &str) -> Result<Vec<u8>> {
    let mut dec = zstd::stream::read::Decoder::new(data).map_err(|e| {
        PolarError::InvalidInput(format!("{where_label}: invalid zstd frame ({e})"))
    })?;
    let mut out = Vec::with_capacity(expected.min(16 << 20));
    let mut buf = [0u8; 32 * 1024];
    loop {
        let n = dec.read(&mut buf).map_err(|e| {
            PolarError::InvalidInput(format!("{where_label}: invalid zstd frame ({e})"))
        })?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > expected {
            return Err(PolarError::InvalidInput(format!(
                "{where_label}: the frame does not end at its {expected:#x} raw bytes"
            )));
        }
        out.extend_from_slice(&buf[..n]);
    }
    if out.len() != expected {
        return Err(PolarError::InvalidInput(format!(
            "{where_label}: the frame does not end at its {expected:#x} raw bytes"
        )));
    }
    Ok(out)
}

/// Decompress up to `max_out` bytes from the start of a Zstandard frame (for header peeking).
pub fn zstd_peek(data: &[u8], max_out: usize) -> Option<Vec<u8>> {
    let mut dec = zstd::stream::read::Decoder::new(data).ok()?;
    let mut out = vec![0u8; max_out];
    let mut filled = 0usize;
    while filled < max_out {
        match dec.read(&mut out[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(_) => return None,
        }
    }
    out.truncate(filled);
    Some(out)
}

/// Decompress a single Zstandard frame and return `(decoded_bytes, consumed_input_bytes)`.
/// Rejects if decoded length exceeds `max_out`.
pub fn zstd_decode_single_frame(
    data: &[u8],
    max_out: usize,
    where_label: &str,
) -> Result<(Vec<u8>, usize)> {
    let mut cursor = std::io::Cursor::new(data);
    let mut dec = zstd::stream::read::Decoder::new(&mut cursor).map_err(|e| {
        PolarError::InvalidInput(format!("{where_label}: invalid zstd frame ({e})"))
    })?;
    let mut out = Vec::new();
    let mut buf = [0u8; 32 * 1024];
    loop {
        let n = dec.read(&mut buf).map_err(|e| {
            PolarError::InvalidInput(format!("{where_label}: invalid zstd frame ({e})"))
        })?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > max_out {
            return Err(PolarError::InvalidInput(format!(
                "{where_label}: frame is longer than {max_out:#x} bytes"
            )));
        }
        out.extend_from_slice(&buf[..n]);
    }
    let mut reader = dec.finish();
    use std::io::Seek as _;
    let consumed = reader.stream_position().unwrap_or(0) as usize;
    Ok((out, consumed))
}

/// Decompress a zlib stream.
pub fn zlib_decompress(data: &[u8], where_label: &str) -> Result<Vec<u8>> {
    let mut dec = ZlibDecoder::new(data);
    let mut out = Vec::new();
    dec.read_to_end(&mut out).map_err(|e| {
        PolarError::InvalidInput(format!("{where_label}: invalid zlib stream ({e})"))
    })?;
    Ok(out)
}

/// Decompress a single zlib stream bounded by `max_out`, returning `(decoded, consumed_bytes)`.
pub fn zlib_decompress_one(data: &[u8], max_out: usize) -> Option<(Vec<u8>, usize)> {
    let mut dec = ZlibDecoder::new(data);
    let mut out = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        match dec.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if out.len().saturating_add(n) > max_out {
                    return None;
                }
                out.extend_from_slice(&buf[..n]);
            }
            Err(_) => return None,
        }
    }
    let consumed = dec.total_in() as usize;
    if consumed == 0 {
        return None;
    }
    Some((out, consumed))
}

/// Peek up to `max_out` bytes from a zlib stream.
pub fn zlib_peek(data: &[u8], max_out: usize) -> Option<Vec<u8>> {
    let mut dec = ZlibDecoder::new(data);
    let mut out = vec![0u8; max_out];
    let mut filled = 0usize;
    while filled < max_out {
        match dec.read(&mut out[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(_) => return None,
        }
    }
    out.truncate(filled);
    Some(out)
}

/// Decompress a raw deflate stream (no zlib header, `wbits = -15`).
pub fn raw_deflate_decompress(
    data: &[u8],
    max_out: Option<usize>,
    where_label: &str,
) -> Result<Vec<u8>> {
    let mut dec = DeflateDecoder::new(data);
    let mut out = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = dec.read(&mut buf).map_err(|e| {
            PolarError::InvalidInput(format!("{where_label}: invalid Deflate stream ({e})"))
        })?;
        if n == 0 {
            break;
        }
        if let Some(limit) = max_out {
            if out.len().saturating_add(n) > limit {
                out.extend_from_slice(&buf[..limit - out.len()]);
                break;
            }
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

/// Decompress a raw LZ4 block with an optional dictionary slice (for linked blocks).
pub fn lz4_decompress_block(
    raw: &[u8],
    uncompressed_size: usize,
    dict: Option<&[u8]>,
    where_label: &str,
) -> Result<Vec<u8>> {
    let res = match dict {
        Some(d) if !d.is_empty() => {
            lz4_flex::block::decompress_with_dict(raw, uncompressed_size, d)
        }
        _ => lz4_flex::block::decompress(raw, uncompressed_size),
    };
    res.map_err(|e| PolarError::InvalidInput(format!("{where_label}: invalid LZ4 data: {e}")))
}
