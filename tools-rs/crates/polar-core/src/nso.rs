//! Switch code module loader (`NSO0` / `NRO0`) supporting raw, LZ4, and ZBIC
//! (`libzbicdec.so` via `libloading`) segments (port of `dm/tools/nso.py`).

use std::collections::HashMap;
use std::ffi::{c_char, c_long, c_void, CStr};
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use libloading::Library;
use sha2::{Digest, Sha256};

use crate::env::EnvOverlay;
use crate::error::{PolarError, Result};

pub const PAGE: usize = 0x1000;
pub const LZ4_MAX_RATIO: usize = 255;
pub const SIZE_MAX: usize = 0x7FFF_FFFF;
pub const NSO_ZSTD: u32 = 1 << 7;
pub const NRO_COMPRESSED: u32 = 1 << 1;
pub const SEGMENT_NAMES: [&str; 3] = ["text", "ro", "data"];

pub const ZBIC_LIB_ENV: &str = "DM_ZBIC_LIB";
pub const ZBIC_MISSING: &str = "ZBIC (zstd) segments need libzbicdec (the APK carries it; elsewhere DM_ZBIC_LIB=<a build of dm/third_party/zstd-zbic>) or the zbic package (python3 -m pip install zbic==1.0.1.post1)";

/// Loaded Switch code module image (`text + ro + data`, without `bss`).
#[derive(Debug, Clone)]
pub struct Module {
    pub image: Vec<u8>,
    /// `[(memory_offset, size); 3]` for `(text, ro, data)`.
    pub segments: [(usize, usize); 3],
    pub bss: usize,
    /// Full 32-byte module build ID (tools key on `&build_id[..16]`).
    pub build_id: [u8; 32],
}

impl Module {
    /// End offset of `.text` (`segments[0].1`).
    pub fn text_end(&self) -> usize {
        self.segments[0].1
    }

    /// Lowercase hex of the first 16 bytes of `build_id` (standard Polar build ID).
    pub fn build_id_hex16(&self) -> String {
        hex_lower(&self.build_id[..16])
    }

    /// Lowercase hex of all 32 bytes of `build_id`.
    pub fn build_id_hex32(&self) -> String {
        hex_lower(&self.build_id)
    }
}

type ZbicDecompressFn = unsafe extern "C" fn(*mut c_void, usize, *const c_void, usize) -> c_long;
type ZbicErrorNameFn = unsafe extern "C" fn(c_long) -> *const c_char;

struct ZbicLib {
    _lib: Library,
    decompress: ZbicDecompressFn,
    error_name: ZbicErrorNameFn,
}

// SAFETY: `libzbicdec.so` functions (`zbic_decompress`, `zbic_error_name`) are
// stateless C functions operating exclusively on caller-owned buffers.
unsafe impl Send for ZbicLib {}
unsafe impl Sync for ZbicLib {}

impl ZbicLib {
    fn open(path: &str) -> Result<Self> {
        // SAFETY: Loading a dynamic library specified by `DM_ZBIC_LIB` or the
        // Android APK's `libzbicdec.so`.
        let lib = unsafe { Library::new(path) }.map_err(|e| {
            PolarError::InvalidInput(format!("{ZBIC_LIB_ENV}: {path} does not load ({e})"))
        })?;
        // SAFETY: Resolving documented `libzbicdec` C ABI symbols; copied function
        // pointers remain valid for the lifetime of `_lib` stored in `Self`.
        let decompress = unsafe {
            let sym = lib
                .get::<ZbicDecompressFn>(b"zbic_decompress\0")
                .map_err(|e| {
                    PolarError::InvalidInput(format!(
                        "{ZBIC_LIB_ENV}: {path} missing zbic_decompress ({e})"
                    ))
                })?;
            *sym
        };
        let error_name = unsafe {
            let sym = lib
                .get::<ZbicErrorNameFn>(b"zbic_error_name\0")
                .map_err(|e| {
                    PolarError::InvalidInput(format!(
                        "{ZBIC_LIB_ENV}: {path} missing zbic_error_name ({e})"
                    ))
                })?;
            *sym
        };
        Ok(Self {
            _lib: lib,
            decompress,
            error_name,
        })
    }

    fn decode(&self, raw: &[u8], expected_size: usize) -> std::result::Result<Vec<u8>, String> {
        let mut out = vec![0u8; expected_size];
        let dst_ptr = if expected_size == 0 {
            std::ptr::null_mut()
        } else {
            out.as_mut_ptr().cast::<c_void>()
        };
        let src_ptr = if raw.is_empty() {
            std::ptr::null()
        } else {
            raw.as_ptr().cast::<c_void>()
        };
        // SAFETY: `dst_ptr` points to `expected_size` writable bytes (or null when 0),
        // `src_ptr` points to `raw.len()` readable bytes (or null when 0).
        let n = unsafe { (self.decompress)(dst_ptr, expected_size, src_ptr, raw.len()) };
        if n < 0 {
            // SAFETY: `zbic_error_name` returns a static NUL-terminated string (or null).
            let err_ptr = unsafe { (self.error_name)(n) };
            let msg = if err_ptr.is_null() {
                format!("error code {n}")
            } else {
                // SAFETY: Verified non-null NUL-terminated C string from `libzbicdec`.
                unsafe { CStr::from_ptr(err_ptr) }
                    .to_string_lossy()
                    .into_owned()
            };
            return Err(msg);
        }
        let got = usize::try_from(n).unwrap_or(0).min(expected_size);
        out.truncate(got);
        Ok(out)
    }
}

fn load_zbic_lib(path: &str) -> Result<Arc<ZbicLib>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<ZbicLib>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = match cache.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    if let Some(existing) = guard.get(path) {
        return Ok(Arc::clone(existing));
    }
    let loaded = Arc::new(ZbicLib::open(path)?);
    guard.insert(path.to_owned(), Arc::clone(&loaded));
    Ok(loaded)
}

fn zbic_lib_path(env: &EnvOverlay) -> Option<String> {
    if let Some(explicit) = env.get_non_empty(ZBIC_LIB_ENV) {
        return Some(explicit.to_owned());
    }
    #[cfg(target_os = "android")]
    {
        Some("libzbicdec.so".to_owned())
    }
    #[cfg(not(target_os = "android"))]
    {
        None
    }
}

fn decode_zbic_segment(raw: &[u8], size: usize, what: &str, env: &EnvOverlay) -> Result<Vec<u8>> {
    let Some(lib_path) = zbic_lib_path(env) else {
        return Err(PolarError::InvalidInput(format!("{what}: {ZBIC_MISSING}")));
    };
    let lib =
        load_zbic_lib(&lib_path).map_err(|e| PolarError::InvalidInput(format!("{what}: {e}")))?;
    match lib.decode(raw, size) {
        Ok(out) => {
            if out.len() != size {
                return Err(PolarError::InvalidInput(format!(
                    "{what}: ZBIC decompresses to {:#x} bytes, not the {size:#x} of the header: the file is damaged",
                    out.len()
                )));
            }
            Ok(out)
        }
        Err(err) => {
            if err.contains("too small") {
                Err(PolarError::InvalidInput(format!(
                    "{what}: ZBIC decompresses to more than the {size:#x} bytes of the header: the file is damaged"
                )))
            } else {
                Err(PolarError::InvalidInput(format!(
                    "{what}: ZBIC does not decompress ({err})"
                )))
            }
        }
    }
}

/// Load and validate an `NSO0` or `NRO0` binary from raw bytes using process env.
pub fn load(d: &[u8], name: &str) -> Result<Module> {
    load_with_env(d, name, &EnvOverlay::from_process())
}

/// Load and validate an `NSO0` or `NRO0` binary from raw bytes using an explicit `EnvOverlay`.
pub fn load_with_env(d: &[u8], name: &str, env: &EnvOverlay) -> Result<Module> {
    struct ParsedHeader {
        flags: u32,
        stored: [(usize, usize, usize); 3],
        csz: [usize; 3],
        bss: usize,
        build_id: [u8; 32],
    }

    let ParsedHeader {
        flags,
        stored,
        csz,
        bss,
        build_id,
    } = if d.len() >= 4 && &d[0..4] == b"NSO0" {
        if d.len() < 0x100 {
            return Err(PolarError::InvalidInput(format!(
                "{name}: the NSO header is cut short ({} bytes)",
                d.len()
            )));
        }
        let flags = read_u32_le(d, 0x0C)?;
        let mut stored = [(0usize, 0usize, 0usize); 3];
        let mut csz = [0usize; 3];
        for i in 0..3 {
            let fo = read_u32_le(d, 0x10 + i * 0x10)? as usize;
            let mo = read_u32_le(d, 0x14 + i * 0x10)? as usize;
            let sz = read_u32_le(d, 0x18 + i * 0x10)? as usize;
            let comp = read_u32_le(d, 0x60 + i * 4)? as usize;
            stored[i] = (fo, mo, sz);
            csz[i] = if ((flags >> i) & 1) != 0 { comp } else { sz };
        }
        let bss = read_u32_le(d, 0x3C)? as usize;
        let mut bid = [0u8; 32];
        bid.copy_from_slice(&d[0x40..0x60]);

        for i in 0..3 {
            let (fo, mo, sz) = stored[i];
            let c = csz[i];
            let what = format!("{name}: {} segment", SEGMENT_NAMES[i]);
            if !mo.is_multiple_of(PAGE) {
                return Err(PolarError::InvalidInput(format!(
                    "{what} is at {mo:#x}, not on a page"
                )));
            }
            if sz > SIZE_MAX {
                return Err(PolarError::InvalidInput(format!(
                    "{what} claims {sz:#x} bytes, more than Horizon loads"
                )));
            }
            if fo.checked_add(c).is_none_or(|e| e > d.len()) {
                return Err(PolarError::InvalidInput(format!(
                    "{what} is stored at {fo:#x}..{:#x}, past the end of the file ({:#x} bytes): the file is cut short or damaged",
                    fo.saturating_add(c),
                    d.len()
                )));
            }
            if ((flags >> i) & 1) != 0 && c > sz {
                return Err(PolarError::InvalidInput(format!(
                    "{what} is stored compressed in {c:#x} bytes, more than its {sz:#x}"
                )));
            }
            if ((flags >> i) & 1) != 0
                && (flags & NSO_ZSTD) == 0
                && sz > c.saturating_mul(LZ4_MAX_RATIO)
            {
                return Err(PolarError::InvalidInput(format!(
                    "{what} claims {sz:#x} bytes from {c:#x} stored, more than LZ4 can produce"
                )));
            }
        }
        if stored[0].1 != 0 {
            return Err(PolarError::InvalidInput(format!(
                "{name}: text segment is at {:#x}, not at 0",
                stored[0].1
            )));
        }
        for i in 1..3 {
            let prev_end = stored[i - 1].1.saturating_add(stored[i - 1].2);
            if stored[i].1 < prev_end {
                return Err(PolarError::InvalidInput(format!(
                    "{name}: {} segment at {:#x} overlaps the {} segment before it",
                    SEGMENT_NAMES[i],
                    stored[i].1,
                    SEGMENT_NAMES[i - 1]
                )));
            }
        }
        ParsedHeader {
            flags,
            stored,
            csz,
            bss,
            build_id: bid,
        }
    } else if d.len() >= 0x14 && &d[0x10..0x14] == b"NRO0" {
        if d.len() < 0x80 {
            return Err(PolarError::InvalidInput(format!(
                "{name}: the NRO header is cut short ({} bytes)",
                d.len()
            )));
        }
        let size = read_u32_le(d, 0x18)? as usize;
        let nflags = read_u32_le(d, 0x1C)?;
        if (nflags & NRO_COMPRESSED) != 0 {
            return Err(PolarError::InvalidInput(format!(
                "{name}: a compressed NRO (system 23.0.0+), which this loader does not decode yet"
            )));
        }
        let mut stored = [(0usize, 0usize, 0usize); 3];
        let mut csz = [0usize; 3];
        for i in 0..3 {
            let o = read_u32_le(d, 0x20 + 8 * i)? as usize;
            let sz = read_u32_le(d, 0x24 + 8 * i)? as usize;
            stored[i] = (o, o, sz);
            csz[i] = sz;
        }
        let bss = read_u32_le(d, 0x38)? as usize;
        let mut bid = [0u8; 32];
        bid.copy_from_slice(&d[0x40..0x60]);

        let mut at = 0usize;
        for (i, &(o, _, sz)) in stored.iter().enumerate() {
            if !sz.is_multiple_of(PAGE) || o != at {
                return Err(PolarError::InvalidInput(format!(
                    "{name}: {} segment {o:#x}..{:#x} is not whole pages right after the one before it (at {at:#x})",
                    SEGMENT_NAMES[i],
                    o.saturating_add(sz)
                )));
            }
            at = at.saturating_add(sz);
        }
        if at != size {
            return Err(PolarError::InvalidInput(format!(
                "{name}: the segments end at {at:#x}, not at the module's size {size:#x}"
            )));
        }
        if size > d.len() {
            return Err(PolarError::InvalidInput(format!(
                "{name}: the module is {size:#x} bytes, the file {:#x}: the file is cut short or damaged",
                d.len()
            )));
        }
        ParsedHeader {
            flags: 0,
            stored,
            csz,
            bss,
            build_id: bid,
        }
    } else {
        let magic = &d[..d.len().min(4)];
        return Err(PolarError::InvalidInput(format!(
            "{name}: not an NSO or NRO (magic {magic:?})"
        )));
    };

    let end = stored[2]
        .1
        .checked_add(stored[2].2)
        .ok_or_else(|| PolarError::InvalidInput(format!("{name}: segment span overflow")))?;
    if end > d.len().saturating_mul(LZ4_MAX_RATIO) {
        return Err(PolarError::InvalidInput(format!(
            "{name}: the segments span {end:#x} bytes, more than a file of {:#x} bytes can fill (a gap of zeros between them)",
            d.len()
        )));
    }

    let mut img = vec![0u8; end];
    for i in 0..3 {
        let (fo, mo, sz) = stored[i];
        let c = csz[i];
        let src = &d[fo..fo + c];
        let seg_bytes: std::borrow::Cow<'_, [u8]> = if ((flags >> i) & 1) != 0 {
            if (flags & NSO_ZSTD) != 0 {
                let decoded = decode_zbic_segment(
                    src,
                    sz,
                    &format!("{name}: {} segment", SEGMENT_NAMES[i]),
                    env,
                )?;
                std::borrow::Cow::Owned(decoded)
            } else {
                let decoded = lz4_flex::block::decompress(src, sz).map_err(|e| {
                    PolarError::InvalidInput(format!(
                        "{name}: {} segment does not decompress ({e})",
                        SEGMENT_NAMES[i]
                    ))
                })?;
                std::borrow::Cow::Owned(decoded)
            }
        } else {
            std::borrow::Cow::Borrowed(src)
        };

        if seg_bytes.len() != sz {
            return Err(PolarError::InvalidInput(format!(
                "{name}: {} segment decompresses to {:#x} bytes, not the {sz:#x} of the header: the file is damaged",
                SEGMENT_NAMES[i],
                seg_bytes.len()
            )));
        }
        if ((flags >> (3 + i)) & 1) != 0 {
            let expected = &d[0xA0 + 0x20 * i..0xC0 + 0x20 * i];
            let actual: [u8; 32] = Sha256::digest(&seg_bytes).into();
            if actual.as_slice() != expected {
                return Err(PolarError::InvalidInput(format!(
                    "{name}: {} segment does not match its SHA-256 in the header: the file is damaged",
                    SEGMENT_NAMES[i]
                )));
            }
        }
        img[mo..mo + sz].copy_from_slice(&seg_bytes);
    }

    let segments = [
        (stored[0].1, stored[0].2),
        (stored[1].1, stored[1].2),
        (stored[2].1, stored[2].2),
    ];
    Ok(Module {
        image: img,
        segments,
        bss,
        build_id,
    })
}

/// Read and load an NSO/NRO file from disk.
pub fn read_file(path: impl AsRef<Path>, env: &EnvOverlay) -> Result<Module> {
    let p = path.as_ref();
    let bytes = fs::read(p).map_err(|e| PolarError::io(format!("reading {}", p.display()), e))?;
    load_with_env(&bytes, &p.display().to_string(), env)
}

fn read_u32_le(b: &[u8], off: usize) -> Result<u32> {
    let s = b
        .get(off..off + 4)
        .ok_or_else(|| PolarError::InvalidInput("truncated u32 in NSO/NRO".to_owned()))?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_lz4_nso(text: &[u8], ro: &[u8], data: &[u8]) -> Vec<u8> {
        let text_c = lz4_flex::block::compress(text);
        let ro_c = lz4_flex::block::compress(ro);
        let data_c = lz4_flex::block::compress(data);

        let mut hdr = vec![0u8; 0x100];
        hdr[0..4].copy_from_slice(b"NSO0");
        // flags: bits 0,1,2 compressed + bits 3,4,5 check hash
        let flags: u32 = 0b111_111;
        hdr[0x0C..0x10].copy_from_slice(&flags.to_le_bytes());

        let fo0 = 0x100u32;
        let fo1 = fo0 + text_c.len() as u32;
        let fo2 = fo1 + ro_c.len() as u32;
        let mo0 = 0u32;
        let mo1 = (text.len().div_ceil(PAGE) * PAGE) as u32;
        let mo2 = mo1 + (ro.len().div_ceil(PAGE) * PAGE) as u32;

        let segs = [
            (fo0, mo0, text.len() as u32, text_c.len() as u32, text),
            (fo1, mo1, ro.len() as u32, ro_c.len() as u32, ro),
            (fo2, mo2, data.len() as u32, data_c.len() as u32, data),
        ];
        for (i, (fo, mo, sz, csz, raw)) in segs.iter().enumerate() {
            hdr[0x10 + i * 0x10..0x14 + i * 0x10].copy_from_slice(&fo.to_le_bytes());
            hdr[0x14 + i * 0x10..0x18 + i * 0x10].copy_from_slice(&mo.to_le_bytes());
            hdr[0x18 + i * 0x10..0x1C + i * 0x10].copy_from_slice(&sz.to_le_bytes());
            hdr[0x60 + i * 4..0x64 + i * 4].copy_from_slice(&csz.to_le_bytes());
            let sha: [u8; 32] = Sha256::digest(raw).into();
            hdr[0xA0 + i * 0x20..0xC0 + i * 0x20].copy_from_slice(&sha);
        }
        hdr[0x3C..0x40].copy_from_slice(&0x2000u32.to_le_bytes());
        hdr[0x40..0x50].copy_from_slice(&[0xAB; 16]);

        hdr.extend_from_slice(&text_c);
        hdr.extend_from_slice(&ro_c);
        hdr.extend_from_slice(&data_c);
        hdr
    }

    #[test]
    fn loads_lz4_nso_and_verifies_segment_hashes() {
        let text = vec![0x11u8; 0x1000];
        let ro = vec![0x22u8; 0x800];
        let data = vec![0x33u8; 0x400];
        let raw = build_lz4_nso(&text, &ro, &data);

        let m = load_with_env(&raw, "test_main", &EnvOverlay::empty()).unwrap();
        assert_eq!(m.segments, [(0, 0x1000), (0x1000, 0x800), (0x2000, 0x400)]);
        assert_eq!(m.bss, 0x2000);
        assert_eq!(m.build_id_hex16(), "abababababababababababababababab");
        assert_eq!(&m.image[0..0x1000], text.as_slice());
        assert_eq!(&m.image[0x1000..0x1800], ro.as_slice());
        assert_eq!(&m.image[0x2000..0x2400], data.as_slice());

        // Corrupt a hash byte -> must fail
        let mut corrupted = raw.clone();
        corrupted[0xA0] ^= 0xFF;
        assert!(load_with_env(&corrupted, "bad_hash", &EnvOverlay::empty()).is_err());
    }

    #[test]
    fn rejects_truncated_and_zbic_without_library() {
        assert!(load_with_env(b"NSO0short", "short", &EnvOverlay::empty()).is_err());
        let mut zbic_nso = build_lz4_nso(&[1u8; 0x100], &[2u8; 0x100], &[3u8; 0x100]);
        let flags = u32::from_le_bytes([
            zbic_nso[0x0C],
            zbic_nso[0x0D],
            zbic_nso[0x0E],
            zbic_nso[0x0F],
        ]) | NSO_ZSTD;
        zbic_nso[0x0C..0x10].copy_from_slice(&flags.to_le_bytes());
        let err = load_with_env(&zbic_nso, "zbic", &EnvOverlay::empty()).unwrap_err();
        assert!(err.to_string().contains("libzbicdec"));
    }
}
