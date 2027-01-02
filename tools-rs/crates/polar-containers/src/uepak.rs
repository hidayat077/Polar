//! Unreal Engine `.pak` (v4/5/8/9/11), IoStore `.utoc`/`.ucas`, `.ushaderbytecode` (v1/v2),
//! hardware-accelerated AES-256 ECB + key search, CityHash64, and `LSLG`/`SAGE` records
//! (port of `dm/gfx/tools/uepak.py` and `dm/gfx/tools/ue_aes.c`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use aes::cipher::{generic_array::GenericArray, BlockDecrypt, KeyInit};
use aes::Aes256;
use flate2::read::ZlibDecoder;
use memchr::memmem;
use polar_core::env::EnvOverlay;
use polar_core::nso;
use polar_core::romfs::{ReadAt, RomFile, RomFs};
use polar_core::{PolarError, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};

pub const PAK_MAGIC: u32 = 0x5a6f_12e1;
pub const ARCHIVE_VERSION: u32 = 2;
pub const ARCHIVE_V1: u32 = 1;
pub const JOB_MAGIC: u32 = 0x4a4f_4d44; // "DMOJ"
pub const OUT_MAGIC: u32 = 0x524f_4d44; // "DMOR"

pub const TOC_MAGIC: &[u8; 16] = b"-==--==--==--==-";
pub const IO_SHADER_LIBRARY: u8 = 8;
pub const IO_SHADER_CODE: u8 = 9;
pub const IO_EXPORT_BUNDLE: u8 = 1;
pub const IO_EXPORT_BUNDLE_427: u8 = 2;

pub const CTL_NVN2: [u8; 8] = [0x34, 0x12, 0x76, 0x98, 0xc9, 0x00, 0x00, 0x00];
const LZ4_RATIO: usize = 255;

/// Map UE `EShaderFrequency` to Polar stage tag.
pub fn freq_name(freq: u8) -> Option<&'static str> {
    match freq {
        0 => Some("vs"),
        1 => Some("hs"),
        2 => Some("ds"),
        3 => Some("ps"),
        4 => Some("gs"),
        5 => Some("cs"),
        _ => None,
    }
}

/// Hardware-accelerated AES-256 ECB decryption (uses AES-NI on x86_64 and ARMv8 Crypto on aarch64).
pub fn aes_decrypt(key: &[u8; 32], data: &[u8]) -> Result<Vec<u8>> {
    if (data.len() & 15) != 0 {
        return Err(PolarError::InvalidInput(
            "AES-256 ECB: data must be a multiple of 16 bytes".to_owned(),
        ));
    }
    let cipher = Aes256::new(GenericArray::from_slice(key));
    let mut out = data.to_vec();
    for chunk in out.as_chunks_mut::<16>().0 {
        cipher.decrypt_block(GenericArray::from_mut_slice(chunk));
    }
    Ok(out)
}

#[inline]
fn mount_point_ok(d: &[u8; 16]) -> bool {
    let n = i32::from_le_bytes([d[0], d[1], d[2], d[3]]);
    if !(2..512).contains(&n) {
        return false;
    }
    if d[4] != b'.' && d[4] != b'/' {
        return false;
    }
    let n = n as usize;
    let end = (4 + n).min(16);
    let check_end = (4 + n - 1).min(16);
    for &c in &d[4..check_end] {
        if !(0x20..0x7f).contains(&c) {
            return false;
        }
    }
    !(end - 4 == n && d[end - 1] != 0)
}

#[inline]
fn key_opens_block(key: &[u8; 32], blk: &[u8; 16]) -> bool {
    let cipher = Aes256::new(GenericArray::from_slice(key));
    let mut dec = *blk;
    cipher.decrypt_block(GenericArray::from_mut_slice(&mut dec));
    mount_point_ok(&dec)
}

/// Scan `img[lo..hi]` at 4-byte alignment for a 32-byte window with `>= 20` distinct bytes
/// that decrypts `blk` to a valid Unreal FString mount point (pure-Rust replacement for `ue_aes.c`).
pub fn find_key_in_span(img: &[u8], lo: usize, hi: usize, blk: &[u8; 16]) -> Option<[u8; 32]> {
    if hi <= lo + 32 || hi > img.len() {
        return None;
    }
    let limit = hi - 32;
    let mut a = lo;
    while a < limit {
        let w = &img[a..a + 32];
        let mut bm = [0u64; 4];
        for &c in w {
            bm[usize::from(c >> 6)] |= 1u64 << (c & 63);
        }
        let distinct =
            bm[0].count_ones() + bm[1].count_ones() + bm[2].count_ones() + bm[3].count_ones();
        if distinct >= 20 {
            let mut key = [0u8; 32];
            key.copy_from_slice(w);
            if key_opens_block(&key, blk) {
                return Some(key);
            }
        }
        a += 4;
    }
    None
}

/// Find 32-byte keys assembled by ARM64 `adrp` + `ldr qA`/`ldr qB` + `stp qA, qB, [x0]`.
pub fn code_keys(img: &[u8], lo: usize) -> Vec<[u8; 32]> {
    let words_len = lo.min(img.len()) / 4;
    let mut w = Vec::with_capacity(words_len);
    for &chunk in img[..words_len * 4].as_chunks::<4>().0 {
        w.push(u32::from_le_bytes(chunk));
    }
    let mut out = Vec::new();
    for (i, &x) in w.iter().enumerate() {
        if (x & 0xffff_83e0) != 0xad00_0000 {
            continue;
        }
        let mut page = [None::<i64>; 32];
        let mut half = [None::<i64>; 32];
        let start = i.saturating_sub(8);
        for (j, &y) in w[start..i].iter().enumerate() {
            let idx = start + j;
            let rd = (y & 31) as usize;
            if (y & 0x9f00_0000) == 0x9000_0000 {
                let mut imm = (((y >> 29) & 3) | (((y >> 5) & 0x7_ffff) << 2)) as i64;
                if (imm & (1 << 20)) != 0 {
                    imm -= 1 << 21;
                }
                page[rd] = Some((((idx * 4) & !0xfff) as i64) + (imm << 12));
            } else if (y & 0xffc0_0000) == 0x3dc0_0000 {
                let rn = ((y >> 5) & 31) as usize;
                if let Some(base) = page[rn] {
                    half[rd] = Some(base + i64::from((y >> 10) & 0xfff) * 16);
                } else {
                    page[rd] = None;
                    half[rd] = None;
                }
            } else {
                page[rd] = None;
                half[rd] = None;
            }
        }
        let ra = (x & 31) as usize;
        let rb = ((x >> 10) & 31) as usize;
        if let (Some(a), Some(b)) = (half[ra], half[rb]) {
            if a >= 0 && b >= 0 {
                let a = a as usize;
                let b = b as usize;
                if a + 16 <= img.len() && b + 16 <= img.len() {
                    let mut key = [0u8; 32];
                    key[..16].copy_from_slice(&img[a..a + 16]);
                    key[16..32].copy_from_slice(&img[b..b + 16]);
                    out.push(key);
                }
            }
        }
    }
    out
}

/// Google CityHash64 1.1 (exact port of `uepak.py::city64`).
pub fn city64(s: &[u8]) -> u64 {
    const K0: u64 = 0xc3a5_c85c_97cb_3127;
    const K1: u64 = 0xb492_b66f_be98_f273;
    const K2: u64 = 0x9ae1_6a3b_2f90_404f;
    #[inline]
    fn f64(s: &[u8], i: usize) -> u64 {
        u64::from_le_bytes([
            s[i],
            s[i + 1],
            s[i + 2],
            s[i + 3],
            s[i + 4],
            s[i + 5],
            s[i + 6],
            s[i + 7],
        ])
    }
    #[inline]
    fn f32(s: &[u8], i: usize) -> u64 {
        u64::from(u32::from_le_bytes([s[i], s[i + 1], s[i + 2], s[i + 3]]))
    }
    #[inline]
    fn h16(u: u64, v: u64, mul: u64) -> u64 {
        let mut a = (u ^ v).wrapping_mul(mul);
        a ^= a >> 47;
        let mut b = (v ^ a).wrapping_mul(mul);
        b ^= b >> 47;
        b.wrapping_mul(mul)
    }
    #[inline]
    fn weak(s: &[u8], i: usize, mut a: u64, mut b: u64) -> (u64, u64) {
        let w = f64(s, i);
        let x = f64(s, i + 8);
        let y = f64(s, i + 16);
        let z = f64(s, i + 24);
        a = a.wrapping_add(w);
        b = b.wrapping_add(a).wrapping_add(z).rotate_right(21);
        let c = a;
        a = a.wrapping_add(x).wrapping_add(y);
        b = b.wrapping_add(a.rotate_right(44));
        (a.wrapping_add(z), b.wrapping_add(c))
    }

    let n = s.len();
    if n <= 16 {
        if n >= 8 {
            let mul = K2.wrapping_add((n as u64) * 2);
            let a = f64(s, 0).wrapping_add(K2);
            let b = f64(s, n - 8);
            return h16(
                b.rotate_right(37).wrapping_mul(mul).wrapping_add(a),
                a.rotate_right(25).wrapping_add(b).wrapping_mul(mul),
                mul,
            );
        }
        if n >= 4 {
            let mul = K2.wrapping_add((n as u64) * 2);
            return h16((n as u64).wrapping_add(f32(s, 0) << 3), f32(s, n - 4), mul);
        }
        if n > 0 {
            let y = u64::from(s[0]).wrapping_add(u64::from(s[n >> 1]) << 8);
            let z = (n as u64).wrapping_add(u64::from(s[n - 1]) << 2);
            let v = y.wrapping_mul(K2) ^ z.wrapping_mul(K0);
            return (v ^ (v >> 47)).wrapping_mul(K2);
        }
        return K2;
    }
    let mul = K2.wrapping_add((n as u64) * 2);
    if n <= 32 {
        let a = f64(s, 0).wrapping_mul(K1);
        let b = f64(s, 8);
        let c = f64(s, n - 8).wrapping_mul(mul);
        let d = f64(s, n - 16).wrapping_mul(K2);
        return h16(
            a.wrapping_add(b)
                .rotate_right(43)
                .wrapping_add(c.rotate_right(30))
                .wrapping_add(d),
            a.wrapping_add(b.wrapping_add(K2).rotate_right(18))
                .wrapping_add(c),
            mul,
        );
    }
    if n <= 64 {
        let a = f64(s, 0).wrapping_mul(K2);
        let b = f64(s, 8);
        let c = f64(s, n - 24);
        let d = f64(s, n - 32);
        let e = f64(s, 16).wrapping_mul(K2);
        let f = f64(s, 24).wrapping_mul(9);
        let g = f64(s, n - 8);
        let h = f64(s, n - 16).wrapping_mul(mul);
        let u = a
            .wrapping_add(g)
            .rotate_right(43)
            .wrapping_add(b.rotate_right(30).wrapping_add(c).wrapping_mul(9));
        let v = (a.wrapping_add(g) ^ d).wrapping_add(f).wrapping_add(1);
        let w = u
            .wrapping_add(v)
            .wrapping_mul(mul)
            .swap_bytes()
            .wrapping_add(h);
        let x = e.wrapping_add(f).rotate_right(42).wrapping_add(c);
        let y = v
            .wrapping_add(w)
            .wrapping_mul(mul)
            .swap_bytes()
            .wrapping_add(g)
            .wrapping_mul(mul);
        let z = e.wrapping_add(f).wrapping_add(c);
        let a2 = x
            .wrapping_add(z)
            .wrapping_mul(mul)
            .wrapping_add(y)
            .swap_bytes()
            .wrapping_add(b);
        let mut b2 = z
            .wrapping_add(a2)
            .wrapping_mul(mul)
            .wrapping_add(d)
            .wrapping_add(h);
        b2 = (b2 ^ (b2 >> 47)).wrapping_mul(mul);
        return b2.wrapping_add(x);
    }
    let mut x = f64(s, n - 40);
    let mut y = f64(s, n - 16).wrapping_add(f64(s, n - 56));
    let mut z = h16(
        f64(s, n - 48).wrapping_add(n as u64),
        f64(s, n - 24),
        0x9ddf_ea08_eb38_2d69,
    );
    let mut v = weak(s, n - 64, n as u64, z);
    let mut w = weak(s, n - 32, y.wrapping_add(K1), x);
    x = x.wrapping_mul(K1).wrapping_add(f64(s, 0));
    let mut left = (n - 1) & !63;
    let mut i = 0usize;
    while left > 0 {
        x = x
            .wrapping_add(y)
            .wrapping_add(v.0)
            .wrapping_add(f64(s, i + 8))
            .rotate_right(37)
            .wrapping_mul(K1);
        y = y
            .wrapping_add(v.1)
            .wrapping_add(f64(s, i + 48))
            .rotate_right(42)
            .wrapping_mul(K1);
        x ^= w.1;
        y = y.wrapping_add(v.0).wrapping_add(f64(s, i + 40));
        z = z.wrapping_add(w.0).rotate_right(33).wrapping_mul(K1);
        v = weak(s, i, v.1.wrapping_mul(K1), x.wrapping_add(w.0));
        w = weak(
            s,
            i + 32,
            z.wrapping_add(w.1),
            y.wrapping_add(f64(s, i + 16)),
        );
        std::mem::swap(&mut z, &mut x);
        i += 64;
        left -= 64;
    }
    const MUL: u64 = 0x9ddf_ea08_eb38_2d69;
    h16(
        h16(v.0, w.0, MUL)
            .wrapping_add((y ^ (y >> 47)).wrapping_mul(K1))
            .wrapping_add(z),
        h16(v.1, w.1, MUL).wrapping_add(x),
        MUL,
    )
}

struct TableReader<'a> {
    b: &'a [u8],
    o: usize,
    what: String,
}

impl<'a> TableReader<'a> {
    fn new(b: &'a [u8], o: usize, what: impl Into<String>) -> Self {
        Self {
            b,
            o,
            what: what.into(),
        }
    }

    fn raw(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.o.checked_add(n).ok_or_else(|| {
            PolarError::InvalidInput(format!("{}: overflow reading {n:#x} bytes", self.what))
        })?;
        let s = self.b.get(self.o..end).ok_or_else(|| {
            PolarError::InvalidInput(format!(
                "{}: {n:#x} bytes at {:#x} do not fit in its {:#x}",
                self.what,
                self.o,
                self.b.len()
            ))
        })?;
        self.o = end;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.raw(1)?[0])
    }

    fn u32(&mut self) -> Result<u32> {
        let s = self.raw(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }

    fn i32(&mut self) -> Result<i32> {
        Ok(self.u32()? as i32)
    }

    fn u64(&mut self) -> Result<u64> {
        let s = self.raw(8)?;
        Ok(u64::from_le_bytes([
            s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
        ]))
    }

    fn i64(&mut self) -> Result<i64> {
        Ok(self.u64()? as i64)
    }

    fn fstr(&mut self) -> Result<String> {
        let n = self.i32()?;
        if n < 0 {
            let cnt = (-n) as usize;
            let bytes = self.raw(cnt * 2)?;
            let units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| u16::from_le_bytes(c))
                .collect();
            let trimmed = units.strip_suffix(&[0]).unwrap_or(&units);
            return Ok(String::from_utf16_lossy(trimmed));
        }
        if n == 0 {
            return Ok(String::new());
        }
        let bytes = self.raw(n as usize)?;
        let trimmed = bytes.strip_suffix(&[0]).unwrap_or(bytes);
        Ok(String::from_utf8_lossy(trimmed).into_owned())
    }
}

/// Parsed Unreal `.pak` footer metadata.
#[derive(Debug, Clone)]
pub struct PakFooter {
    pub encrypted_index: bool,
    pub index_offset: u64,
    pub index_size: u64,
    pub methods: Vec<String>,
    pub version: u32,
}

fn legacy_method_name(m: u32) -> String {
    match m {
        1 => "Zlib".to_owned(),
        2 => "Gzip".to_owned(),
        3 => "LZ5".to_owned(),
        4 => "Custom".to_owned(),
        _ => format!("flags {m}"),
    }
}

pub fn is_legacy_version(ver: u32) -> bool {
    matches!(ver, 4 | 5 | 8 | 9)
}

fn magic_back<R: ReadAt + ?Sized>(reader: &R) -> Result<(u64, u32)> {
    let size = reader.len();
    for (back, foot) in [
        (0x2cu64, 0x2du64),
        (0xc8, 0xc8 + 21),
        (0xcc, 0xcc + 21),
        (0xcd, 0xcd + 21),
    ] {
        if size < foot {
            continue;
        }
        let buf = reader.read_range(size - back, 8)?;
        let m = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        let ver = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
        if m == PAK_MAGIC {
            return Ok((back, ver));
        }
    }
    Err(PolarError::InvalidInput("no pak footer".to_owned()))
}

pub fn magic_in_tail<R: ReadAt + ?Sized>(reader: &R, span: u64) -> bool {
    let size = reader.len();
    let start = size.saturating_sub(span);
    let len = (size - start) as usize;
    reader
        .read_range(start, len)
        .is_ok_and(|b| memmem::find(&b, &PAK_MAGIC.to_le_bytes()).is_some())
}

pub fn pak_version<R: ReadAt + ?Sized>(reader: &R) -> Result<u32> {
    Ok(magic_back(reader)?.1)
}

pub fn footer<R: ReadAt + ?Sized>(reader: &R) -> Result<PakFooter> {
    let size = reader.len();
    let (back, ver) = magic_back(reader)?;
    if (matches!(ver, 4 | 5 | 11) && (matches!(ver, 4 | 5)) != (back == 0x2c))
        || (matches!(ver, 8 | 9) && back == 0x2c)
    {
        return Err(PolarError::InvalidInput(format!(
            "a version {ver} pak footer with its magic {back:#x} bytes from the end, where that version has none"
        )));
    }
    let (enc, ioff, isz, methods) = if matches!(ver, 4 | 5) {
        let ft = reader.read_range(size - 0x2d, 0x2d)?;
        let ioff = u64::from_le_bytes([
            ft[9], ft[10], ft[11], ft[12], ft[13], ft[14], ft[15], ft[16],
        ]);
        let isz = u64::from_le_bytes([
            ft[17], ft[18], ft[19], ft[20], ft[21], ft[22], ft[23], ft[24],
        ]);
        let methods = (1..8).map(legacy_method_name).collect();
        (ft[0] != 0, ioff, isz, methods)
    } else if matches!(ver, 8 | 9 | 11) {
        let total = (back + 21) as usize;
        let ft = reader.read_range(size - (back + 21), total)?;
        let k = 21usize;
        let ioff = u64::from_le_bytes([
            ft[k + 8],
            ft[k + 9],
            ft[k + 10],
            ft[k + 11],
            ft[k + 12],
            ft[k + 13],
            ft[k + 14],
            ft[k + 15],
        ]);
        let isz = u64::from_le_bytes([
            ft[k + 16],
            ft[k + 17],
            ft[k + 18],
            ft[k + 19],
            ft[k + 20],
            ft[k + 21],
            ft[k + 22],
            ft[k + 23],
        ]);
        let moff = if ver == 9 {
            k + (back as usize) - 160
        } else {
            k + 44
        };
        let mut methods = Vec::with_capacity(5);
        for i in 0..5 {
            let s = &ft[moff + 32 * i..moff + 32 + 32 * i];
            let trimmed = match s.iter().rposition(|&b| b != 0) {
                Some(idx) => &s[..=idx],
                None => &[],
            };
            methods.push(trimmed.iter().map(|&b| char::from(b)).collect());
        }
        (ft[k - 1] != 0, ioff, isz, methods)
    } else {
        return Err(PolarError::InvalidInput(format!(
            "pak version {ver}, only 4, 5, 8, 9 and 11 are read"
        )));
    };
    if ioff.checked_add(isz).is_none_or(|e| e > size) {
        return Err(PolarError::InvalidInput(format!(
            "the index ({isz:#x} bytes at {ioff:#x}) runs past the end of the pak"
        )));
    }
    Ok(PakFooter {
        encrypted_index: enc,
        index_offset: ioff,
        index_size: isz,
        methods,
        version: ver,
    })
}

/// Normalize POSIX path (matching Python `posixpath.normpath`).
pub fn posix_normpath(path: &str) -> String {
    if path.is_empty() {
        return ".".to_owned();
    }
    let initial_slashes = if path.starts_with('/') {
        if path.starts_with("//") && !path.starts_with("///") {
            2
        } else {
            1
        }
    } else {
        0
    };
    let mut comps: Vec<&str> = Vec::new();
    for comp in path.split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp != ".."
            || (initial_slashes == 0 && comps.is_empty())
            || comps.last().copied() == Some("..")
        {
            comps.push(comp);
        } else if !comps.is_empty() {
            comps.pop();
        }
    }
    let mut out = "/".repeat(initial_slashes);
    out.push_str(&comps.join("/"));
    if out.is_empty() {
        ".".to_owned()
    } else {
        out
    }
}

pub fn strip_leading_dotdot(path: &str) -> String {
    let mut s = path;
    while let Some(rest) = s.strip_prefix("../") {
        s = rest;
    }
    s.to_owned()
}

/// Cached AES key lookup across one or more `main` NSO paths.
pub struct KeyStore {
    mains: Vec<String>,
    env: EnvOverlay,
    imgs: BTreeMap<String, (Vec<u8>, usize, usize)>,
    ckeys_cache: BTreeMap<String, Vec<[u8; 32]>>,
    pub found: Vec<[u8; 32]>,
}

static GLOBAL_PAK_KEY_CACHE: OnceLock<Mutex<BTreeMap<String, [u8; 32]>>> = OnceLock::new();

fn global_pak_cache() -> &'static Mutex<BTreeMap<String, [u8; 32]>> {
    GLOBAL_PAK_KEY_CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

impl KeyStore {
    pub fn new(mains: Vec<String>, env: EnvOverlay) -> Self {
        Self {
            mains,
            env,
            imgs: BTreeMap::new(),
            ckeys_cache: BTreeMap::new(),
            found: Vec::new(),
        }
    }

    fn ensure_main_loaded(&mut self, path: &str) -> Result<()> {
        if !self.imgs.contains_key(path) {
            let f = RomFile::open_path(path, &self.env)?;
            let raw = f.read_all()?;
            let m = nso::load_with_env(&raw, path, &self.env)?;
            let lo = m.segments[1].0;
            let hi = m.image.len();
            self.imgs.insert(path.to_owned(), (m.image, lo, hi));
        }
        Ok(())
    }

    /// Find the AES-256 key for an encrypted `.pak` (returns `Ok(None)` if unencrypted).
    pub fn key_for_pak<R: ReadAt + ?Sized>(&mut self, reader: &R) -> Result<Option<[u8; 32]>> {
        let ft = footer(reader)?;
        if !ft.encrypted_index {
            return Ok(None);
        }
        let cache_id = format!("{}:{}", reader.label(), reader.len());
        if let Ok(cache) = global_pak_cache().lock() {
            if let Some(&k) = cache.get(&cache_id) {
                if !self.found.contains(&k) {
                    self.found.push(k);
                }
                return Ok(Some(k));
            }
        }
        let blk_vec = reader.read_range(ft.index_offset, 16)?;
        let mut blk = [0u8; 16];
        blk.copy_from_slice(&blk_vec);
        if let Some(k) = self.find_key_for_block(&blk)? {
            if let Ok(mut cache) = global_pak_cache().lock() {
                cache.insert(cache_id, k);
            }
            return Ok(Some(k));
        }
        Err(PolarError::InvalidInput(format!(
            "{}: the index is encrypted and no key in main (a 32-byte window or two 16-byte literals its code stores together) decrypts it",
            reader.label()
        )))
    }

    /// Find an AES-256 key that decrypts `blk` to an Unreal FString mount point.
    pub fn find_key_for_block(&mut self, blk: &[u8; 16]) -> Result<Option<[u8; 32]>> {
        for &k in &self.found {
            if key_opens_block(&k, blk) {
                return Ok(Some(k));
            }
        }
        let mains = self.mains.clone();
        for m in mains {
            self.ensure_main_loaded(&m)?;
            let found_span = {
                let Some((img, lo, hi)) = self.imgs.get(&m) else {
                    continue;
                };
                find_key_in_span(img, *lo, *hi, blk)
            };
            // Fast hardware-accelerated AES-NI / ARMv8 span scan first (~15 ms).
            if let Some(k) = found_span {
                if !self.found.contains(&k) {
                    self.found.push(k);
                }
                return Ok(Some(k));
            }
            // Fallback to ARM64 split-literal `code_keys()`.
            let ckeys = if let Some(cached) = self.ckeys_cache.get(&m) {
                cached.clone()
            } else {
                let computed = match self.imgs.get(&m) {
                    Some((img, lo, _)) => code_keys(img, *lo),
                    None => Vec::new(),
                };
                self.ckeys_cache.insert(m.clone(), computed.clone());
                computed
            };
            for k in ckeys {
                if key_opens_block(&k, blk) {
                    if !self.found.contains(&k) {
                        self.found.push(k);
                    }
                    return Ok(Some(k));
                }
            }
        }
        Ok(None)
    }
}

/// Decoded `.pak` entry metadata.
#[derive(Debug, Clone)]
pub struct PakEntry {
    pub off: u64,
    pub raw: usize,
    pub size: usize,
    pub method: String,
    pub encrypted: bool,
    pub block_size: usize,
    pub blocks: Vec<(u64, usize)>,
}

enum PakIndexMap {
    Legacy(BTreeMap<String, PakEntry>),
    V11 {
        enc: Vec<u8>,
        files: BTreeMap<String, usize>,
    },
}

/// Opened Unreal `.pak` reader backed by `RomFile` (`ReadAt`).
pub struct Pak {
    pub path: String,
    pub reader: RomFile,
    pub key: Option<[u8; 32]>,
    pub mount: String,
    pub version: u32,
    pub methods: Vec<String>,
    index_map: PakIndexMap,
}

impl Pak {
    pub fn open(reader: RomFile, key: Option<[u8; 32]>) -> Result<Self> {
        let path = reader.label().to_owned();
        let ft = footer(&reader)?;
        if ft.encrypted_index && key.is_none() {
            return Err(PolarError::InvalidInput(format!(
                "{path}: the index is encrypted and no key was given"
            )));
        }
        let idx_bytes = read_at_maybe_enc(
            &reader,
            key.as_ref(),
            ft.index_offset,
            ft.index_size as usize,
            ft.encrypted_index,
        )?;
        let mut r = TableReader::new(&idx_bytes, 0, format!("{path}: the index"));
        let mount = r.fstr()?;
        let count = r.i32()? as usize;
        if is_legacy_version(ft.version) {
            let mut files = BTreeMap::new();
            for _ in 0..count {
                let name = r.fstr()?;
                let off = r.i64()? as u64;
                let size = r.i64()? as usize;
                let raw = r.i64()? as usize;
                let meth = r.i32()? as u32;
                let _sha1 = r.raw(20)?;
                let mut raw_blocks = Vec::new();
                if meth != 0 {
                    let nb = r.i32()? as usize;
                    for _ in 0..nb {
                        let s = r.i64()? as u64;
                        let t = r.i64()? as u64;
                        raw_blocks.push((s, t));
                    }
                }
                let e = r.u8()? != 0;
                let bsz = r.u32()? as usize;
                let head = 53
                    + if meth != 0 {
                        4 + 16 * raw_blocks.len()
                    } else {
                        0
                    };
                let blocks = if raw_blocks.is_empty() {
                    vec![(head as u64, size)]
                } else if ft.version < 5 {
                    raw_blocks
                        .into_iter()
                        .map(|(s, t)| (s - off, (t - s) as usize))
                        .collect()
                } else {
                    raw_blocks
                        .into_iter()
                        .map(|(s, t)| (s, (t - s) as usize))
                        .collect()
                };
                let method = if meth == 0 {
                    String::new()
                } else if ft.version < 8 {
                    legacy_method_name(meth)
                } else if (meth as usize) <= ft.methods.len() {
                    ft.methods[meth as usize - 1].clone()
                } else {
                    format!("method {meth}")
                };
                files.insert(
                    name,
                    PakEntry {
                        off,
                        raw,
                        size,
                        method,
                        encrypted: e,
                        block_size: bsz,
                        blocks,
                    },
                );
            }
            return Ok(Self {
                path,
                reader,
                key,
                mount,
                version: ft.version,
                methods: ft.methods,
                index_map: PakIndexMap::Legacy(files),
            });
        }

        let _path_hash_seed = r.u64()?;
        if r.i32()? != 0 {
            let _ = r.u64()?;
            let _ = r.u64()?;
            let _ = r.raw(20)?;
        }
        if r.i32()? == 0 {
            return Err(PolarError::InvalidInput(format!(
                "{path}: no full directory index"
            )));
        }
        let doff = r.u64()?;
        let dsz = r.u64()? as usize;
        let _dsha = r.raw(20)?;
        let enc_len = r.i32()? as usize;
        let enc = r.raw(enc_len)?.to_vec();
        if r.i32()? != 0 {
            return Err(PolarError::InvalidInput(format!(
                "{path}: unencoded entries are not read"
            )));
        }
        let dir_bytes = read_at_maybe_enc(&reader, key.as_ref(), doff, dsz, ft.encrypted_index)?;
        let mut d = TableReader::new(&dir_bytes, 0, format!("{path}: the directory index"));
        let mut files = BTreeMap::new();
        let ndirs = d.i32()? as usize;
        for _ in 0..ndirs {
            let dn = d.fstr()?;
            let nfiles = d.i32()? as usize;
            for _ in 0..nfiles {
                let fnm = d.fstr()?;
                let off = d.i32()? as usize;
                let full = format!("{dn}{fnm}");
                files.insert(full.trim_start_matches('/').to_owned(), off);
            }
        }
        Ok(Self {
            path,
            reader,
            key,
            mount,
            version: ft.version,
            methods: ft.methods,
            index_map: PakIndexMap::V11 { enc, files },
        })
    }

    pub fn file_names(&self) -> Vec<String> {
        match &self.index_map {
            PakIndexMap::Legacy(m) => m.keys().cloned().collect(),
            PakIndexMap::V11 { files, .. } => files.keys().cloned().collect(),
        }
    }

    pub fn entry(&self, name: &str) -> Result<PakEntry> {
        match &self.index_map {
            PakIndexMap::Legacy(m) => m.get(name).cloned().ok_or_else(|| {
                PolarError::InvalidInput(format!("{}: missing entry {name}", self.path))
            }),
            PakIndexMap::V11 { enc, files } => {
                let &off = files.get(name).ok_or_else(|| {
                    PolarError::InvalidInput(format!("{}: missing entry {name}", self.path))
                })?;
                let mut r =
                    TableReader::new(enc, off, format!("{}: the entry of {name}", self.path));
                let v = r.u32()?;
                let mut bsz = ((v & 0x3f) as usize) << 11;
                if (v & 0x3f) == 0x3f {
                    bsz = r.u32()? as usize;
                }
                let nblk = ((v >> 6) & 0xffff) as usize;
                let encrypted = ((v >> 22) & 1) != 0;
                let meth = ((v >> 23) & 0x3f) as usize;
                let foff = if ((v >> 31) & 1) != 0 {
                    u64::from(r.u32()?)
                } else {
                    r.u64()?
                };
                let raw = if ((v >> 30) & 1) != 0 {
                    r.u32()? as usize
                } else {
                    r.u64()? as usize
                };
                let size = if meth != 0 {
                    if ((v >> 29) & 1) != 0 {
                        r.u32()? as usize
                    } else {
                        r.u64()? as usize
                    }
                } else {
                    raw
                };
                let mut cur = 53u64 + if meth != 0 { 4 + 16 * (nblk as u64) } else { 0 };
                if nblk == 1 && bsz == 0 {
                    bsz = raw;
                }
                let mut blocks = Vec::with_capacity(nblk);
                if nblk == 1 && !encrypted {
                    blocks.push((cur, size));
                } else {
                    for _ in 0..nblk {
                        let s = r.u32()? as usize;
                        blocks.push((cur, s));
                        cur += if encrypted {
                            ((s + 15) & !15) as u64
                        } else {
                            s as u64
                        };
                    }
                }
                if meth > self.methods.len() || (meth > 0 && self.methods[meth - 1].is_empty()) {
                    return Err(PolarError::InvalidInput(format!(
                        "{}: {name} names compression method {meth}, which the footer does not",
                        self.path
                    )));
                }
                Ok(PakEntry {
                    off: foff,
                    raw,
                    size,
                    method: if meth > 0 {
                        self.methods[meth - 1].clone()
                    } else {
                        String::new()
                    },
                    encrypted,
                    block_size: bsz,
                    blocks,
                })
            }
        }
    }

    pub fn read_file<F>(&self, name: &str, mut decode: Option<F>) -> Result<Vec<u8>>
    where
        F: FnMut(&[u8], usize) -> Result<Vec<u8>>,
    {
        let e = self.entry(name)?;
        if e.method.is_empty() {
            return read_at_maybe_enc(
                &self.reader,
                self.key.as_ref(),
                e.off + 53,
                e.size,
                e.encrypted,
            );
        }
        let method_lower = e.method.to_ascii_lowercase();
        let mut out = Vec::with_capacity(e.raw);
        let mut left = e.raw;
        for (i, &(s, n)) in e.blocks.iter().enumerate() {
            let k = left.min(e.block_size);
            let raw_blk =
                read_at_maybe_enc(&self.reader, self.key.as_ref(), e.off + s, n, e.encrypted)?;
            let dec = match method_lower.as_str() {
                "zlib" => zlib_block(&raw_blk, k).map_err(|err| {
                    PolarError::InvalidInput(format!(
                        "{}: {name} block {i} does not decode ({err})",
                        self.path
                    ))
                })?,
                "lz4" => {
                    let want = lz4_raw(&raw_blk, k, name)?;
                    lz4_flex::block::decompress(&raw_blk, want).map_err(|err| {
                        PolarError::InvalidInput(format!(
                            "{}: {name} block {i} does not decode ({err})",
                            self.path
                        ))
                    })?
                }
                "zstd" | "zstandard" => {
                    zstd::stream::decode_all(raw_blk.as_slice()).map_err(|err| {
                        PolarError::InvalidInput(format!(
                            "{}: {name} block {i} does not decode ({err})",
                            self.path
                        ))
                    })?
                }
                _ => {
                    let dec_fn = decode.as_mut().ok_or_else(|| {
                        PolarError::InvalidInput(format!(
                            "{name} is {}-compressed in the pak",
                            e.method
                        ))
                    })?;
                    dec_fn(&raw_blk, k)?
                }
            };
            if dec.len() != k {
                return Err(PolarError::InvalidInput(format!(
                    "{}: {name} block {i} decodes to {:#x} bytes, not {k:#x}",
                    self.path,
                    dec.len()
                )));
            }
            out.extend_from_slice(&dec);
            left -= k;
        }
        Ok(out)
    }
}

fn read_at_maybe_enc<R: ReadAt + ?Sized>(
    reader: &R,
    key: Option<&[u8; 32]>,
    off: u64,
    n: usize,
    enc: bool,
) -> Result<Vec<u8>> {
    if enc {
        let Some(k) = key else {
            return Err(PolarError::InvalidInput(format!(
                "{}: {n:#x} encrypted bytes at {off:#x} and no key was given",
                reader.label()
            )));
        };
        let aligned = (n + 15) & !15;
        let raw = reader.read_range(off, aligned)?;
        let mut dec = aes_decrypt(k, &raw)?;
        dec.truncate(n);
        Ok(dec)
    } else {
        reader.read_range(off, n)
    }
}

pub fn zlib_block(b: &[u8], k: usize) -> Result<Vec<u8>> {
    let mut dec = ZlibDecoder::new(b);
    let mut out = Vec::with_capacity(k);
    let mut limited = (&mut dec).take(k.max(1) as u64);
    limited
        .read_to_end(&mut out)
        .map_err(|e| PolarError::InvalidInput(format!("zlib block error: {e}")))?;
    // Verify stream reached EOF within k bytes.
    let mut extra = [0u8; 1];
    if dec.read(&mut extra).unwrap_or(1) != 0 {
        return Err(PolarError::InvalidInput(format!(
            "the stream does not end within its {k:#x} raw bytes"
        )));
    }
    Ok(out)
}

pub fn lz4_raw(b: &[u8], k: usize, where_label: &str) -> Result<usize> {
    if k > LZ4_RATIO.saturating_mul(b.len()) {
        return Err(PolarError::InvalidInput(format!(
            "{where_label}: an LZ4 block of {:#x} bytes cannot hold {k:#x}",
            b.len()
        )));
    }
    Ok(k)
}

/// Parsed `.ushaderbytecode` archive (version 1 or 2).
#[derive(Debug, Clone)]
pub struct ShaderArchive {
    pub version: u32,
    pub maps: Vec<(u32, u32)>,
    /// `(offset, stored_size, raw_size, frequency)`
    pub shaders: Vec<(u64, u32, u32, u8)>,
    pub indices: Vec<u32>,
    pub code_offset: usize,
    pub v1_entries: Vec<usize>,
}

pub fn parse_archive(b: &[u8], what: &str) -> Result<ShaderArchive> {
    let mut r = TableReader::new(b, 0, what);
    let ver = r.u32()?;
    if ver == ARCHIVE_V1 {
        let n = r.u32()? as usize;
        let mut shaders = Vec::with_capacity(n);
        let mut ents = Vec::with_capacity(n);
        let mut off = 0u64;
        for _ in 0..n {
            let e = r.o;
            let _ = r.raw(28)?;
            let size = r.u32()?;
            let raw = r.u32()?;
            let fr = r.u8()?;
            shaders.push((off, size, raw, fr));
            ents.push(e);
            off += u64::from(size);
        }
        return Ok(ShaderArchive {
            version: ver,
            maps: Vec::new(),
            shaders,
            indices: Vec::new(),
            code_offset: r.o,
            v1_entries: ents,
        });
    }
    if ver != ARCHIVE_VERSION {
        return Err(PolarError::InvalidInput(format!(
            "not a version {ARCHIVE_V1} or {ARCHIVE_VERSION} shader code archive"
        )));
    }
    let nmap = r.u32()? as usize;
    let _ = r.raw(20 * nmap)?;
    let nsh = r.u32()? as usize;
    let _ = r.raw(20 * nsh)?;
    let nmaps = r.u32()? as usize;
    let mut maps = Vec::with_capacity(nmaps);
    for _ in 0..nmaps {
        let a = r.u32()?;
        let c = r.u32()?;
        let _ = r.u32()?;
        let _ = r.u32()?;
        maps.push((a, c));
    }
    let nshaders = r.u32()? as usize;
    let mut shaders = Vec::with_capacity(nshaders);
    for _ in 0..nshaders {
        let off = r.u64()?;
        let sz = r.u32()?;
        let raw = r.u32()?;
        let fr = r.u8()?;
        shaders.push((off, sz, raw, fr));
    }
    let npre = r.u32()? as usize;
    let _ = r.raw(16 * npre)?;
    let nidx = r.u32()? as usize;
    let mut indices = Vec::with_capacity(nidx);
    for _ in 0..nidx {
        indices.push(r.u32()?);
    }
    Ok(ShaderArchive {
        version: ver,
        maps,
        shaders,
        indices,
        code_offset: r.o,
        v1_entries: Vec::new(),
    })
}

/// Write a decoded `.ushaderbytecode` archive streamingly.
pub fn write_decoded_archive<W: Write, I>(
    out: &mut W,
    b: &[u8],
    a: &ShaderArchive,
    raws: I,
) -> Result<()>
where
    I: IntoIterator<Item = Result<Vec<u8>>>,
{
    if a.version == ARCHIVE_V1 {
        out.write_all(&b[..8])
            .map_err(|e| PolarError::io("writing v1 archive header", e))?;
        for (&(_, _, raw, fr), &e) in a.shaders.iter().zip(a.v1_entries.iter()) {
            out.write_all(&b[e..e + 28])
                .map_err(|err| PolarError::io("writing v1 entry prefix", err))?;
            out.write_all(&raw.to_le_bytes())
                .map_err(|err| PolarError::io("writing v1 size", err))?;
            out.write_all(&raw.to_le_bytes())
                .map_err(|err| PolarError::io("writing v1 raw", err))?;
            out.write_all(&[fr])
                .map_err(|err| PolarError::io("writing v1 freq", err))?;
        }
        for (&(_, _, raw, _), d_res) in a.shaders.iter().zip(raws) {
            let d = d_res?;
            if d.len() != raw as usize {
                return Err(PolarError::InvalidInput(format!(
                    "decoded shader of {} bytes, the archive says {raw}",
                    d.len()
                )));
            }
            out.write_all(&d)
                .map_err(|err| PolarError::io("writing v1 shader bytes", err))?;
        }
        return Ok(());
    }
    let mut r = TableReader::new(b, 0, "shader code archive");
    let _ = r.u32()?;
    for elem in [20usize, 20, 16] {
        let cnt = r.u32()? as usize;
        let _ = r.raw(elem * cnt)?;
    }
    let ents_at = r.o + 4;
    out.write_all(&b[..ents_at])
        .map_err(|e| PolarError::io("writing v2 archive prefix", e))?;
    let mut ents = Vec::with_capacity(a.shaders.len() * 17);
    let mut off = 0u64;
    for &(_, _, raw, fr) in &a.shaders {
        ents.extend_from_slice(&off.to_le_bytes());
        ents.extend_from_slice(&raw.to_le_bytes());
        ents.extend_from_slice(&raw.to_le_bytes());
        ents.push(fr);
        off += u64::from(raw);
    }
    out.write_all(&ents)
        .map_err(|e| PolarError::io("writing v2 shader entries", e))?;
    out.write_all(&b[ents_at + ents.len()..a.code_offset])
        .map_err(|e| PolarError::io("writing v2 archive tables", e))?;
    for (&(_, _, raw, _), d_res) in a.shaders.iter().zip(raws) {
        let d = d_res?;
        if d.len() != raw as usize {
            return Err(PolarError::InvalidInput(format!(
                "decoded shader of {} bytes, the archive says {raw}",
                d.len()
            )));
        }
        out.write_all(&d)
            .map_err(|e| PolarError::io("writing v2 shader payload", e))?;
    }
    Ok(())
}

/// Try decoding all shaders in a v2 archive via LZ4 (`Ok(None)` if any block needs Oodle).
pub fn try_decode_lz4_archive(b: &[u8], a: &ShaderArchive) -> Option<Vec<Vec<u8>>> {
    let mut out = Vec::with_capacity(a.shaders.len());
    for &(off, size, raw, _) in &a.shaders {
        let start = a.code_offset + off as usize;
        let end = start + size as usize;
        let c = b.get(start..end)?;
        if size == raw {
            out.push(c.to_vec());
            continue;
        }
        if (raw as usize) > LZ4_RATIO.saturating_mul(c.len()) {
            return None;
        }
        let d = lz4_flex::block::decompress(c, raw as usize).ok()?;
        if d.len() != raw as usize || !d.starts_with(b"LSLG") {
            return None;
        }
        out.push(d);
    }
    Some(out)
}

/// Try decoding all shaders in a v1 archive via zlib (`Ok(None)` if any block fails).
pub fn try_decode_zlib_archive(b: &[u8], a: &ShaderArchive) -> Option<Vec<Vec<u8>>> {
    let mut out = Vec::with_capacity(a.shaders.len());
    for &(off, size, raw, _) in &a.shaders {
        let start = a.code_offset + off as usize;
        let end = start + size as usize;
        let c = b.get(start..end)?;
        if size == raw {
            out.push(c.to_vec());
            continue;
        }
        let d = zlib_block(c, raw as usize).ok()?;
        if d.len() != raw as usize || !d.starts_with(b"LSLG") {
            return None;
        }
        out.push(d);
    }
    Some(out)
}

/// IoStore `.utoc` / `.ucas` container reader.
pub struct Toc {
    pub rel_path: String,
    pub key: Option<[u8; 32]>,
    pub version: u8,
    pub block_size: u64,
    pub encrypted: bool,
    pub parts: u32,
    pub part_size: u64,
    pub ids: Vec<[u8; 12]>,
    pub ranges: Vec<(u64, u64)>,
    pub blocks: Vec<(u64, usize, usize, u8)>,
    pub methods: Vec<String>,
    pub dir_index: Vec<u8>,
    pub index: BTreeMap<[u8; 12], usize>,
}

impl Toc {
    pub fn open(romfs: &RomFs, rel_path: &str, key: Option<[u8; 32]>) -> Result<Self> {
        let b = romfs.read_bytes(rel_path)?;
        if b.len() < 144 || &b[..16] != TOC_MAGIC {
            return Err(PolarError::InvalidInput(format!(
                "{rel_path}: not an IoStore TOC"
            )));
        }
        let version = b[16];
        let u32_at = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        let u64_at = |o: usize| {
            u64::from_le_bytes([
                b[o],
                b[o + 1],
                b[o + 2],
                b[o + 3],
                b[o + 4],
                b[o + 5],
                b[o + 6],
                b[o + 7],
            ])
        };
        let hsz = u32_at(20) as usize;
        let n = u32_at(24) as usize;
        let nblk = u32_at(28) as usize;
        let bsz = u32_at(32);
        let nmeth = u32_at(36) as usize;
        let mlen = u32_at(40) as usize;
        let block_size = u64::from(u32_at(44));
        let dsz = u32_at(48) as usize;
        let nparts = u32_at(52);
        if bsz != 12 {
            return Err(PolarError::InvalidInput(format!(
                "{rel_path}: compression block entries of {bsz} bytes"
            )));
        }
        let flags = b[80];
        let encrypted = ((flags >> 1) & 1) != 0;
        let nseeds = if version >= 4 { u32_at(84) as usize } else { 0 };
        let part_size = if version >= 3 && nparts > 1 {
            u64_at(88)
        } else {
            u64::MAX
        };
        let nover = if version >= 5 { u32_at(96) as usize } else { 0 };

        let mut o = hsz;
        let mut ids = Vec::with_capacity(n);
        let mut index = BTreeMap::new();
        for i in 0..n {
            let s = b.get(o + 12 * i..o + 12 * i + 12).ok_or_else(|| {
                PolarError::InvalidInput(format!("{rel_path}: truncated chunk ids"))
            })?;
            let mut id = [0u8; 12];
            id.copy_from_slice(s);
            index.insert(id, i);
            ids.push(id);
        }
        o += 12 * n;
        let mut ranges = Vec::with_capacity(n);
        for i in 0..n {
            let s = b.get(o + 10 * i..o + 10 * i + 10).ok_or_else(|| {
                PolarError::InvalidInput(format!("{rel_path}: truncated chunk ranges"))
            })?;
            let off = u64::from_be_bytes([0, 0, 0, s[0], s[1], s[2], s[3], s[4]]);
            let ln = u64::from_be_bytes([0, 0, 0, s[5], s[6], s[7], s[8], s[9]]);
            ranges.push((off, ln));
        }
        o += 10 * n + 4 * nseeds + 4 * nover;
        let mut blocks = Vec::with_capacity(nblk);
        for i in 0..nblk {
            let e = b
                .get(o + 12 * i..o + 12 * i + 12)
                .ok_or_else(|| PolarError::InvalidInput(format!("{rel_path}: truncated blocks")))?;
            let at = u64::from_le_bytes([e[0], e[1], e[2], e[3], e[4], 0, 0, 0]);
            let stored = u32::from_le_bytes([e[5], e[6], e[7], 0]) as usize;
            let raw = u32::from_le_bytes([e[8], e[9], e[10], 0]) as usize;
            blocks.push((at, stored, raw, e[11]));
        }
        o += 12 * nblk;
        let mut methods = Vec::with_capacity(nmeth);
        for i in 0..nmeth {
            let s = b.get(o + mlen * i..o + mlen * (i + 1)).ok_or_else(|| {
                PolarError::InvalidInput(format!("{rel_path}: truncated methods"))
            })?;
            let trimmed = match s.iter().rposition(|&c| c != 0) {
                Some(idx) => &s[..=idx],
                None => &[],
            };
            methods.push(trimmed.iter().map(|&c| char::from(c)).collect());
        }
        o += mlen * nmeth;
        let dir_raw = if (flags & 8) != 0 && (flags & 4) == 0 {
            b.get(o..o + dsz).unwrap_or(&[])
        } else {
            &[]
        };
        let dir_index = if !dir_raw.is_empty() && encrypted {
            if let Some(ref k) = key {
                let mut padded = dir_raw.to_vec();
                let rem = padded.len() % 16;
                if rem != 0 {
                    padded.resize(padded.len() + (16 - rem), 0);
                }
                let mut dec = aes_decrypt(k, &padded)?;
                dec.truncate(dir_raw.len());
                dec
            } else {
                Vec::new()
            }
        } else {
            dir_raw.to_vec()
        };
        Ok(Self {
            rel_path: rel_path.to_owned(),
            key,
            version,
            block_size,
            encrypted,
            parts: nparts,
            part_size,
            ids,
            ranges,
            blocks,
            methods,
            dir_index,
            index,
        })
    }

    pub fn of_type(&self, t: u8) -> Vec<usize> {
        if self.version < 4 {
            return Vec::new();
        }
        self.ids
            .iter()
            .enumerate()
            .filter_map(|(i, c)| (c[11] == t).then_some(i))
            .collect()
    }

    pub fn export_bundles(&self) -> Vec<usize> {
        let t = if self.version >= 4 {
            IO_EXPORT_BUNDLE
        } else {
            IO_EXPORT_BUNDLE_427
        };
        self.ids
            .iter()
            .enumerate()
            .filter_map(|(i, c)| (c[11] == t).then_some(i))
            .collect()
    }

    pub fn ucas_rel_paths(&self) -> Vec<String> {
        let stem = self
            .rel_path
            .strip_suffix(".utoc")
            .unwrap_or(&self.rel_path);
        (0..self.parts.max(1))
            .map(|k| {
                if k == 0 {
                    format!("{stem}.ucas")
                } else {
                    format!("{stem}_s{k}.ucas")
                }
            })
            .collect()
    }

    pub fn names(&self) -> Result<BTreeMap<usize, String>> {
        if self.dir_index.is_empty() {
            return Ok(BTreeMap::new());
        }
        let mut r = TableReader::new(
            &self.dir_index,
            0,
            format!("{}: the directory index", self.rel_path),
        );
        let mount = r.fstr()?;
        let ndirs = r.i32()? as usize;
        let mut dirs = Vec::with_capacity(ndirs);
        for _ in 0..ndirs {
            dirs.push((r.u32()?, r.u32()?, r.u32()?, r.u32()?));
        }
        let nfiles = r.i32()? as usize;
        let mut files = Vec::with_capacity(nfiles);
        for _ in 0..nfiles {
            files.push((r.u32()?, r.u32()?, r.u32()?));
        }
        let nstrs = r.i32()? as usize;
        let mut strs = Vec::with_capacity(nstrs);
        for _ in 0..nstrs {
            strs.push(r.fstr()?);
        }
        let mut out = BTreeMap::new();
        let none = u32::MAX;
        let mut todo = if dirs.is_empty() {
            Vec::new()
        } else {
            vec![(0usize, String::new())]
        };
        while let Some((d, at)) = todo.pop() {
            let (name, child, sib, mut f) = dirs[d];
            let here = if name != none {
                format!("{at}{}/", strs[name as usize])
            } else {
                at.clone()
            };
            if sib != none {
                todo.push((sib as usize, at));
            }
            if child != none {
                todo.push((child as usize, here.clone()));
            }
            while f != none {
                let (nm, next_f, chunk) = files[f as usize];
                let joined = format!("{mount}{here}{}", strs[nm as usize]);
                let norm = strip_leading_dotdot(&posix_normpath(&joined));
                out.insert(chunk as usize, norm);
                f = next_f;
            }
        }
        Ok(out)
    }

    pub fn read_chunk<F>(
        &self,
        romfs: &RomFs,
        ucas_cache: &mut BTreeMap<String, RomFile>,
        i: usize,
        mut decode: Option<F>,
    ) -> Result<Vec<u8>>
    where
        F: FnMut(&[u8], usize) -> Result<Vec<u8>>,
    {
        if self.encrypted && self.key.is_none() {
            return Err(PolarError::InvalidInput(format!(
                "{}: the container is encrypted and no key was given",
                self.rel_path
            )));
        }
        let (off, ln) = self.ranges[i];
        let first = (off / self.block_size) as usize;
        let last = if ln > 0 {
            ((off + ln - 1) / self.block_size) as usize + 1
        } else {
            first
        };
        let stem = self
            .rel_path
            .strip_suffix(".utoc")
            .unwrap_or(&self.rel_path);
        let mut out = Vec::new();
        for k in first..last {
            let (at, size, raw, m) = self.blocks[k];
            let part = if self.part_size == u64::MAX {
                0
            } else {
                at / self.part_size
            };
            let part_off = if self.part_size == u64::MAX {
                at
            } else {
                at % self.part_size
            };
            let ucas_rel = if part == 0 {
                format!("{stem}.ucas")
            } else {
                format!("{stem}_s{part}.ucas")
            };
            if !ucas_cache.contains_key(&ucas_rel) {
                ucas_cache.insert(ucas_rel.clone(), romfs.open_file(&ucas_rel)?);
            }
            let f = &ucas_cache[&ucas_rel];
            let d = read_at_maybe_enc(f, self.key.as_ref(), part_off, size, self.encrypted)?;
            let meth = if m > 0 {
                self.methods
                    .get(usize::from(m - 1))
                    .map(String::as_str)
                    .unwrap_or("")
            } else {
                ""
            };
            match meth {
                "" => out.extend_from_slice(&d[..raw.min(d.len())]),
                "Oodle" => {
                    let dec_fn = decode.as_mut().ok_or_else(|| {
                        PolarError::InvalidInput(format!(
                            "{}: chunk {i} is Oodle-compressed and no decoder was given",
                            self.rel_path
                        ))
                    })?;
                    out.extend_from_slice(&dec_fn(&d, raw)?);
                }
                "Zlib" => {
                    let mut dec = ZlibDecoder::new(d.as_slice());
                    let mut buf = Vec::with_capacity(raw);
                    dec.read_to_end(&mut buf).map_err(|e| {
                        PolarError::InvalidInput(format!(
                            "{}: zlib chunk decode failed: {e}",
                            self.rel_path
                        ))
                    })?;
                    out.extend_from_slice(&buf);
                }
                "LZ4" => {
                    let buf = lz4_flex::block::decompress(&d, raw).map_err(|e| {
                        PolarError::InvalidInput(format!(
                            "{}: LZ4 chunk decode failed: {e}",
                            self.rel_path
                        ))
                    })?;
                    out.extend_from_slice(&buf);
                }
                other => {
                    return Err(PolarError::InvalidInput(format!(
                        "{}: compression method {other} is not read",
                        self.rel_path
                    )));
                }
            }
        }
        let s = (off - (first as u64) * self.block_size) as usize;
        let ln_u = ln as usize;
        let slice = out.get(s..s + ln_u).ok_or_else(|| {
            PolarError::InvalidInput(format!("{}: chunk {i} slice out of bounds", self.rel_path))
        })?;
        Ok(slice.to_vec())
    }
}

pub fn mount_order(path: &str) -> (u8, u32, String) {
    let base = path.rsplit('/').next().unwrap_or(path);
    let lower = base.to_ascii_lowercase();
    if let Some(stem) = lower.strip_suffix("_p.utoc") {
        let num = stem
            .rsplit_once('_')
            .and_then(|(_, n)| n.parse::<u32>().ok())
            .unwrap_or(0);
        (1, num, path.to_owned())
    } else {
        (0, 0, path.to_owned())
    }
}

/// Inspect encrypted `.utoc` directory index first 16 bytes for key search via `ReadAt`
/// (avoids reading multi-megabyte `.utoc` payloads into RAM).
fn io_first_dir_block(f: &RomFile) -> Option<[u8; 16]> {
    if f.len() < 144 {
        return None;
    }
    let b = f.read_prefix_at(0, 144).ok()?;
    if b.len() < 144 || &b[..16] != TOC_MAGIC {
        return None;
    }
    let flags = b[80];
    if ((flags >> 1) & 1) == 0 || (flags & 8) == 0 || (flags & 4) != 0 {
        return None;
    }
    let version = b[16];
    let u32_at = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as u64;
    let hsz = u32_at(20);
    let n = u32_at(24);
    let nblk = u32_at(28);
    let nmeth = u32_at(36);
    let mlen = u32_at(40);
    let nseeds = if version >= 4 { u32_at(84) } else { 0 };
    let nover = if version >= 5 { u32_at(96) } else { 0 };
    let o = hsz
        .checked_add(12 * n)?
        .checked_add(10 * n)?
        .checked_add(4 * nseeds)?
        .checked_add(4 * nover)?
        .checked_add(12 * nblk)?
        .checked_add(mlen.checked_mul(nmeth)?)?;
    if o.checked_add(16)? > f.len() {
        return None;
    }
    let mut blk = [0u8; 16];
    f.read_exact_at(o, &mut blk).ok()?;
    Some(blk)
}

/// Enumerate all IoStore containers under `romfs` in mount order.
pub fn io_tocs(romfs: &RomFs, mut keys: Option<&mut KeyStore>) -> Result<Vec<Toc>> {
    let files = romfs.walk_files()?;
    let mut out = Vec::new();
    for wf in files {
        if !wf.rel_path.ends_with(".utoc") {
            continue;
        }
        let mut key = None;
        if let Some(ks) = keys.as_deref_mut() {
            if let Ok(f) = romfs.open_file(&wf.rel_path) {
                if let Some(blk) = io_first_dir_block(&f) {
                    if let Ok(found) = ks.find_key_for_block(&blk) {
                        key = found;
                    }
                }
            }
        }
        if let Ok(toc) = Toc::open(romfs, &wf.rel_path, key) {
            out.push(toc);
        }
    }
    out.sort_by_key(|t| mount_order(&t.rel_path));
    Ok(out)
}

pub fn io_shader_tocs(romfs: &RomFs) -> Result<Vec<String>> {
    Ok(io_tocs(romfs, None)?
        .into_iter()
        .filter(|t| !t.of_type(IO_SHADER_LIBRARY).is_empty())
        .map(|t| t.rel_path)
        .collect())
}

pub fn archive_names(romfs: &RomFs) -> Result<Vec<String>> {
    let re = Regex::new(r"(ShaderArchive-[\w-]+?)\.ushaderbytecode")
        .map_err(|e| PolarError::InvalidInput(format!("regex error: {e}")))?;
    let mut names = BTreeSet::new();
    for (fname, is_dir) in romfs.list_dir("")? {
        if !is_dir && fname.starts_with("Manifest_") && fname.ends_with(".txt") {
            if let Ok(raw) = romfs.read_bytes(&fname) {
                let text = String::from_utf8_lossy(&raw);
                for cap in re.captures_iter(&text) {
                    if let Some(m) = cap.get(1) {
                        names.insert(m.as_str().to_owned());
                    }
                }
            }
        }
    }
    Ok(names.into_iter().collect())
}

pub fn io_library_name(toc: &Toc, i: usize, names: &[String]) -> String {
    let h = &toc.ids[i][..8];
    for n in names {
        if let Some(rest) = n.strip_prefix("ShaderArchive-") {
            let lower = rest.to_ascii_lowercase();
            let mut utf16 = Vec::with_capacity(lower.len() * 2);
            for u in lower.encode_utf16() {
                utf16.extend_from_slice(&u.to_le_bytes());
            }
            if city64(&utf16).to_le_bytes().as_slice() == h {
                return n.clone();
            }
        }
    }
    let mut hex = String::with_capacity(16);
    for &b in h {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    format!("ShaderArchive-IoStore-{hex}")
}

/// Convert an IoStore shader library chunk into an uncompressed version 2 `.ushaderbytecode`.
pub fn io_archive<F>(
    romfs: &RomFs,
    tocs: &[Toc],
    chunk_map: &BTreeMap<[u8; 12], (usize, usize)>,
    ucas_cache: &mut BTreeMap<String, RomFile>,
    toc_idx: usize,
    chunk_i: usize,
    decode: &mut F,
) -> Result<Vec<u8>>
where
    F: FnMut(&[u8], usize) -> Result<Vec<u8>>,
{
    let toc = &tocs[toc_idx];
    let lib_bytes = toc.read_chunk(romfs, ucas_cache, chunk_i, Some(&mut *decode))?;
    let mut r = TableReader::new(
        &lib_bytes,
        0,
        format!("{}: shader library chunk {chunk_i}", toc.rel_path),
    );
    if r.u32()? != 1 {
        return Err(PolarError::InvalidInput(format!(
            "{}: shader library chunk {chunk_i} is not version 1",
            toc.rel_path
        )));
    }
    let nmaph = r.u32()? as usize;
    let maph = r.raw(20 * nmaph)?.to_vec();
    let nsh = r.u32()? as usize;
    let shh = r.raw(20 * nsh)?.to_vec();
    let ngids = r.u32()? as usize;
    let mut gids = Vec::with_capacity(ngids);
    for _ in 0..ngids {
        let mut id = [0u8; 12];
        id.copy_from_slice(r.raw(12)?);
        gids.push(id);
    }
    let nmaps = r.u32()? as usize;
    let mut maps = Vec::with_capacity(nmaps);
    for _ in 0..nmaps {
        maps.push((r.u32()?, r.u32()?));
    }
    let n = r.u32()? as usize;
    let mut ents = Vec::with_capacity(n);
    for _ in 0..n {
        ents.push(r.u64()?);
    }
    let ngroups = r.u32()? as usize;
    let mut groups = Vec::with_capacity(ngroups);
    for _ in 0..ngroups {
        groups.push((
            r.u32()? as usize,
            r.u32()? as usize,
            r.u32()? as usize,
            r.u32()? as usize,
        ));
    }
    let nidx = r.u32()? as usize;
    let mut idx = Vec::with_capacity(nidx);
    for _ in 0..nidx {
        idx.push(r.u32()? as usize);
    }
    if r.o != lib_bytes.len() || n != nsh || gids.len() != groups.len() {
        return Err(PolarError::InvalidInput(format!(
            "{}: shader library chunk {chunk_i} does not parse",
            toc.rel_path
        )));
    }
    let mut code: Vec<Option<Vec<u8>>> = vec![None; n];
    for (g, (gid, (first, cnt, raw, stored))) in gids.iter().zip(groups.iter()).enumerate() {
        let Some(&(owner_ti, owner_ci)) = chunk_map.get(gid) else {
            return Err(PolarError::InvalidInput(format!(
                "{}: shader group {g} is in no container under the RomFS",
                toc.rel_path
            )));
        };
        let mut d = tocs[owner_ti].read_chunk(romfs, ucas_cache, owner_ci, Some(&mut *decode))?;
        if d.len() != *stored {
            return Err(PolarError::InvalidInput(format!(
                "{}: shader group {g} is {} bytes, its entry says {stored}",
                toc.rel_path,
                d.len()
            )));
        }
        if *stored < *raw {
            d = decode(&d, *raw)?;
        }
        let mut mine: Vec<(usize, usize)> = idx[*first..*first + *cnt]
            .iter()
            .map(|&s| ((ents[s] >> 34) as usize, s))
            .collect();
        mine.sort_unstable();
        for w in 0..mine.len() {
            let (at, s) = mine[w];
            let nxt = mine.get(w + 1).map(|x| x.0).unwrap_or(*raw);
            if ((ents[s] >> 4) & 0x3fff_ffff) as usize != g {
                return Err(PolarError::InvalidInput(format!(
                    "{}: shader {s} is listed in group {g} but names another",
                    toc.rel_path
                )));
            }
            code[s] = Some(
                d.get(at..nxt)
                    .ok_or_else(|| {
                        PolarError::InvalidInput(format!(
                            "{}: shader {s} slice out of bounds in group {g}",
                            toc.rel_path
                        ))
                    })?
                    .to_vec(),
            );
        }
    }
    let mut out = Vec::new();
    out.extend_from_slice(&ARCHIVE_VERSION.to_le_bytes());
    out.extend_from_slice(&((maph.len() / 20) as u32).to_le_bytes());
    out.extend_from_slice(&maph);
    out.extend_from_slice(&(n as u32).to_le_bytes());
    out.extend_from_slice(&shh);
    out.extend_from_slice(&(maps.len() as u32).to_le_bytes());
    for (a, c) in maps {
        out.extend_from_slice(&a.to_le_bytes());
        out.extend_from_slice(&c.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
    }
    out.extend_from_slice(&(n as u32).to_le_bytes());
    let mut off = 0u64;
    let mut flat_code = Vec::new();
    for (e, c_opt) in ents.iter().zip(code) {
        let c = c_opt.ok_or_else(|| {
            PolarError::InvalidInput(format!("{}: shader missing from groups", toc.rel_path))
        })?;
        let clen = c.len() as u32;
        out.extend_from_slice(&off.to_le_bytes());
        out.extend_from_slice(&clen.to_le_bytes());
        out.extend_from_slice(&clen.to_le_bytes());
        out.push((e & 0xf) as u8);
        off += u64::from(clen);
        flat_code.extend_from_slice(&c);
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(idx.len() as u32).to_le_bytes());
    for x in idx {
        out.extend_from_slice(&(x as u32).to_le_bytes());
    }
    out.extend_from_slice(&flat_code);
    Ok(out)
}

fn dir_of(rel: &str) -> &str {
    rel.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
}

pub fn inline_in_containers(romfs: &RomFs, pak_rel: &str) -> Result<bool> {
    let folder = dir_of(pak_rel);
    let tocs: Vec<Toc> = io_tocs(romfs, None)?
        .into_iter()
        .filter(|t| dir_of(&t.rel_path) == folder)
        .collect();
    Ok(tocs.iter().any(|t| !t.export_bundles().is_empty())
        && !tocs
            .iter()
            .any(|t| !t.of_type(IO_SHADER_LIBRARY).is_empty()))
}

/// Classify a `.pak`: `Some(true)` = inline shaders, `Some(false)` = shader code archives,
/// `None` = neither kind of shader.
pub fn inline_shaders(
    romfs: &RomFs,
    pak_rel: &str,
    key: Option<&[u8; 32]>,
) -> Result<Option<bool>> {
    let f = romfs.open_file(pak_rel)?;
    let ft = footer(&f)?;
    if is_legacy_version(ft.version) {
        if ft.encrypted_index && key.is_none() {
            return Ok(Some(true));
        }
        let idx = read_at_maybe_enc(
            &f,
            key,
            ft.index_offset,
            ft.index_size as usize,
            ft.encrypted_index,
        )?;
        return Ok(Some(memmem::find(&idx, b".ushaderbytecode\0").is_none()));
    }
    if ft.encrypted_index && key.is_none() {
        return Ok(Some(false));
    }
    let idx = read_at_maybe_enc(
        &f,
        key,
        ft.index_offset,
        ft.index_size as usize,
        ft.encrypted_index,
    )?;
    let mut r = TableReader::new(&idx, 0, format!("{pak_rel}: the index"));
    let _mount = r.fstr()?;
    let count = r.i32()?;
    let _seed = r.u64()?;
    if count == 0 {
        return Ok(None);
    }
    if r.i32()? != 0 {
        let _ = r.u64()?;
        let _ = r.u64()?;
        let _ = r.raw(20)?;
    }
    if r.i32()? == 0 {
        return Ok(Some(false));
    }
    let doff = r.u64()?;
    let dsz = r.u64()? as usize;
    let d = read_at_maybe_enc(&f, key, doff, dsz, ft.encrypted_index)?;
    if memmem::find(&d, b".ushaderbytecode\0").is_some() {
        return Ok(Some(false));
    }
    if memmem::find(&d, b".uexp\0").is_some()
        || (memmem::find(&d, b"GlobalShaderCache-").is_some()
            && inline_in_containers(romfs, pak_rel)?)
    {
        return Ok(Some(true));
    }
    Ok(None)
}

/// List Unreal `.pak` relative paths under `romfs` filtered by `inline`.
pub fn unreal_paks(
    romfs: &RomFs,
    inline: Option<bool>,
    keys: &mut KeyStore,
    use_keys: bool,
) -> Result<Vec<String>> {
    let mut paks: Vec<String> = romfs
        .walk_files()?
        .into_iter()
        .filter(|wf| wf.rel_path.ends_with(".pak"))
        .map(|wf| wf.rel_path)
        .collect();
    paks.sort();
    let mut out = Vec::new();
    for p in paks {
        let Ok(f) = romfs.open_file(&p) else {
            continue;
        };
        let k = if use_keys {
            keys.key_for_pak(&f).ok().flatten()
        } else {
            None
        };
        let Ok(inl) = inline_shaders(romfs, &p, k.as_ref()) else {
            continue;
        };
        if inline.is_none() || inl == inline {
            out.push(p);
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchiveListingEntry {
    pub name: String,
    pub pak: String,
    pub path: String,
    pub shaders: usize,
    pub compressed: usize,
    pub compression: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobMeta {
    pub archives: Vec<ArchiveListingEntry>,
    pub records: Vec<(String, usize)>,
}

/// Build `<work>/archives`, `<work>/oodle.job`, and `<work>/job.json` (port of `uepak.py::job`).
pub fn job<F>(
    romfs: &RomFs,
    main_nso: &str,
    work: &Path,
    env: &EnvOverlay,
    mut decode: Option<&mut F>,
) -> Result<(Vec<ArchiveListingEntry>, usize)>
where
    F: FnMut(&[u8], usize) -> Result<Vec<u8>>,
{
    let archives_dir = work.join("archives");
    fs::create_dir_all(&archives_dir)
        .map_err(|e| PolarError::io(format!("creating {}", archives_dir.display()), e))?;
    let mut keys = KeyStore::new(vec![main_nso.to_owned()], env.clone());
    let mut listing = Vec::new();
    let mut recs: Vec<(String, usize, Vec<u8>, u32)> = Vec::new();

    let tocs = io_tocs(romfs, Some(&mut keys))?;
    let has_libs = tocs
        .iter()
        .any(|t| !t.of_type(IO_SHADER_LIBRARY).is_empty());
    if has_libs && decode.is_none() {
        return Err(PolarError::InvalidInput(
            "IoStore shader libraries need the game's decoder (decode)".to_owned(),
        ));
    }
    let names = archive_names(romfs)?;
    let mut chunk_map = BTreeMap::new();
    for (ti, t) in tocs.iter().enumerate().rev() {
        for (k, &c) in t.ids.iter().enumerate() {
            chunk_map.entry(c).or_insert((ti, k));
        }
    }
    let mut seen_libs = BTreeSet::new();
    let mut ucas_cache = BTreeMap::new();
    for (ti, t) in tocs.iter().enumerate().rev() {
        for i in t.of_type(IO_SHADER_LIBRARY) {
            if !seen_libs.insert(t.ids[i]) {
                continue;
            }
            let name = format!("{}.ushaderbytecode", io_library_name(t, i, &names));
            let dec_fn = decode.as_deref_mut().ok_or_else(|| {
                PolarError::InvalidInput("IoStore shader libraries need a decoder".to_owned())
            })?;
            let b = io_archive(romfs, &tocs, &chunk_map, &mut ucas_cache, ti, i, dec_fn)?;
            let count = parse_archive(&b, &name)?.shaders.len();
            fs::write(archives_dir.join(&name), &b)
                .map_err(|e| PolarError::io(format!("writing {name}"), e))?;
            let mut hex_id = String::with_capacity(24);
            for &byte in &t.ids[i] {
                use std::fmt::Write as _;
                let _ = write!(&mut hex_id, "{byte:02x}");
            }
            listing.push(ArchiveListingEntry {
                name,
                pak: t.rel_path.clone(),
                path: format!("chunk {hex_id}"),
                shaders: count,
                compressed: 0,
                compression: "IoStore, decoded".to_owned(),
            });
        }
    }

    for pak_rel in unreal_paks(romfs, Some(false), &mut keys, true)? {
        let f = romfs.open_file(&pak_rel)?;
        let key = keys.key_for_pak(&f)?;
        let p = Pak::open(f, key)?;
        let mut shader_paths: Vec<String> = p
            .file_names()
            .into_iter()
            .filter(|x| x.ends_with(".ushaderbytecode"))
            .collect();
        shader_paths.sort();
        for spath in shader_paths {
            let b = match decode.as_deref_mut() {
                Some(df) => p.read_file(&spath, Some(df))?,
                None => p.read_file::<fn(&[u8], usize) -> Result<Vec<u8>>>(&spath, None)?,
            };
            let a = parse_archive(&b, &format!("{pak_rel}: {spath}"))?;
            let name = spath.rsplit('/').next().unwrap_or(&spath).to_owned();
            let mut comp: Vec<usize> = a
                .shaders
                .iter()
                .enumerate()
                .filter_map(|(i, &(_, size, raw, _))| (size != raw).then_some(i))
                .collect();
            let target = archives_dir.join(&name);
            let mut how = if comp.is_empty() {
                String::new()
            } else {
                "Oodle".to_owned()
            };
            if !comp.is_empty() {
                let decoded_opt = if a.version == ARCHIVE_V1 {
                    try_decode_zlib_archive(&b, &a)
                } else {
                    try_decode_lz4_archive(&b, &a)
                };
                if let Some(decoded) = decoded_opt {
                    let mut out_f = BufWriter::new(File::create(&target).map_err(|e| {
                        PolarError::io(format!("creating {}", target.display()), e)
                    })?);
                    write_decoded_archive(&mut out_f, &b, &a, decoded.into_iter().map(Ok))?;
                    out_f
                        .flush()
                        .map_err(|e| PolarError::io(format!("flushing {}", target.display()), e))?;
                    comp.clear();
                    how = if a.version == ARCHIVE_V1 {
                        "Zlib".to_owned()
                    } else {
                        "LZ4".to_owned()
                    };
                }
            }
            if how != "LZ4" && how != "Zlib" {
                fs::write(&target, &b)
                    .map_err(|e| PolarError::io(format!("writing {}", target.display()), e))?;
            }
            for &i in &comp {
                let (off, size, raw, _) = a.shaders[i];
                let start = a.code_offset + off as usize;
                let end = start + size as usize;
                recs.push((name.clone(), i, b[start..end].to_vec(), raw));
            }
            listing.push(ArchiveListingEntry {
                name,
                pak: pak_rel.clone(),
                path: spath,
                shaders: a.shaders.len(),
                compressed: comp.len(),
                compression: how,
            });
        }
    }

    let job_path = work.join("oodle.job");
    let mut jf = BufWriter::new(
        File::create(&job_path)
            .map_err(|e| PolarError::io(format!("creating {}", job_path.display()), e))?,
    );
    jf.write_all(&JOB_MAGIC.to_le_bytes())
        .map_err(|e| PolarError::io("writing oodle.job magic", e))?;
    jf.write_all(&(recs.len() as u32).to_le_bytes())
        .map_err(|e| PolarError::io("writing oodle.job count", e))?;
    for (_, _, c, raw) in &recs {
        jf.write_all(&(c.len() as u32).to_le_bytes())
            .map_err(|e| PolarError::io("writing oodle.job rec size", e))?;
        jf.write_all(&raw.to_le_bytes())
            .map_err(|e| PolarError::io("writing oodle.job rec raw", e))?;
        jf.write_all(c)
            .map_err(|e| PolarError::io("writing oodle.job rec data", e))?;
    }
    jf.flush()
        .map_err(|e| PolarError::io("flushing oodle.job", e))?;

    let meta = JobMeta {
        archives: listing.clone(),
        records: recs.iter().map(|(n, i, _, _)| (n.clone(), *i)).collect(),
    };
    let meta_json = serde_json::to_string_pretty(&meta)
        .map_err(|e| PolarError::InvalidInput(format!("serializing job.json: {e}")))?;
    fs::write(work.join("job.json"), meta_json)
        .map_err(|e| PolarError::io("writing job.json", e))?;

    Ok((listing, recs.len()))
}

/// Assemble decoded `.ushaderbytecode` archives from `<work>/oodle.job.out` into `out` (streaming one archive at a time).
pub fn finish(work: &Path, out: &Path) -> Result<Vec<String>> {
    let meta_raw = fs::read_to_string(work.join("job.json"))
        .map_err(|e| PolarError::io("reading job.json", e))?;
    let meta: JobMeta = serde_json::from_str(&meta_raw)
        .map_err(|e| PolarError::InvalidInput(format!("parsing job.json: {e}")))?;
    fs::create_dir_all(out)
        .map_err(|e| PolarError::io(format!("creating {}", out.display()), e))?;

    let mut fout = if !meta.records.is_empty() {
        let mut f = File::open(work.join("oodle.job.out"))
            .map_err(|e| PolarError::io("opening oodle.job.out", e))?;
        let mut hdr = [0u8; 8];
        if f.read_exact(&mut hdr).is_err() {
            return Err(PolarError::InvalidInput(
                "the job output does not match the job".to_owned(),
            ));
        }
        let magic = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let n = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
        if magic != OUT_MAGIC || n != meta.records.len() {
            return Err(PolarError::InvalidInput(
                "the job output does not match the job".to_owned(),
            ));
        }
        Some(std::io::BufReader::new(f))
    } else {
        None
    };

    let order: BTreeMap<&str, usize> = meta
        .archives
        .iter()
        .enumerate()
        .map(|(i, x)| (x.name.as_str(), i))
        .collect();
    let mut last_idx = 0usize;
    let mut contiguous = true;
    for (name, _) in &meta.records {
        let Some(&idx) = order.get(name.as_str()) else {
            contiguous = false;
            break;
        };
        if idx < last_idx {
            contiguous = false;
            break;
        }
        last_idx = idx;
    }

    let mut dec_all: Option<BTreeMap<(String, usize), Vec<u8>>> = None;
    if let Some(ref mut rd) = fout {
        if !contiguous {
            let mut map = BTreeMap::new();
            for (name, idx) in &meta.records {
                let mut lb = [0u8; 4];
                if rd.read_exact(&mut lb).is_err() {
                    return Err(PolarError::InvalidInput(
                        "the job output ends early".to_owned(),
                    ));
                }
                let l = u32::from_le_bytes(lb) as usize;
                if l == 0 {
                    return Err(PolarError::InvalidInput(format!(
                        "{name}: shader {idx} was not decoded"
                    )));
                }
                let mut data = vec![0u8; l];
                if rd.read_exact(&mut data).is_err() {
                    return Err(PolarError::InvalidInput(
                        "the job output ends early".to_owned(),
                    ));
                }
                map.insert((name.clone(), *idx), data);
            }
            dec_all = Some(map);
        }
    }

    let mut ri = 0usize;
    let mut out_names = Vec::with_capacity(meta.archives.len());
    for x in &meta.archives {
        let source = work.join("archives").join(&x.name);
        let tmp = out.join(format!("{}.partial", x.name));
        if matches!(x.compression.as_str(), "LZ4" | "Zlib" | "IoStore, decoded") {
            fs::copy(&source, &tmp)
                .map_err(|e| PolarError::io(format!("copying {}", x.name), e))?;
        } else {
            let mut dec_local = BTreeMap::new();
            if dec_all.is_none() {
                if let Some(ref mut rd) = fout {
                    while ri < meta.records.len() && meta.records[ri].0 == x.name {
                        let idx = meta.records[ri].1;
                        ri += 1;
                        let mut lb = [0u8; 4];
                        if rd.read_exact(&mut lb).is_err() {
                            return Err(PolarError::InvalidInput(
                                "the job output ends early".to_owned(),
                            ));
                        }
                        let l = u32::from_le_bytes(lb) as usize;
                        if l == 0 {
                            return Err(PolarError::InvalidInput(format!(
                                "{}: shader {idx} was not decoded",
                                x.name
                            )));
                        }
                        let mut data = vec![0u8; l];
                        if rd.read_exact(&mut data).is_err() {
                            return Err(PolarError::InvalidInput(
                                "the job output ends early".to_owned(),
                            ));
                        }
                        dec_local.insert(idx, data);
                    }
                }
            }
            let src = fs::read(&source)
                .map_err(|e| PolarError::io(format!("reading {}", source.display()), e))?;
            let a = parse_archive(&src, &x.name)?;
            let mut out_f = BufWriter::new(
                File::create(&tmp)
                    .map_err(|e| PolarError::io(format!("creating {}", tmp.display()), e))?,
            );
            let mut raws = Vec::with_capacity(a.shaders.len());
            for (i, &(off, size, _, _)) in a.shaders.iter().enumerate() {
                let bytes = if let Some(ref mut all) = dec_all {
                    all.remove(&(x.name.clone(), i))
                } else {
                    dec_local.remove(&i)
                };
                if let Some(d) = bytes {
                    raws.push(Ok(d));
                } else {
                    let start = a.code_offset + off as usize;
                    let end = start + size as usize;
                    raws.push(Ok(src[start..end].to_vec()));
                }
            }
            write_decoded_archive(&mut out_f, &src, &a, raws)?;
            out_f
                .flush()
                .map_err(|e| PolarError::io(format!("flushing {}", tmp.display()), e))?;
        }
        fs::rename(&tmp, out.join(&x.name))
            .map_err(|e| PolarError::io(format!("renaming {}", x.name), e))?;
        out_names.push(x.name.clone());
    }
    Ok(out_names)
}

/// Parse a decoded Switch `LSLG` record into `(stage_tag, control_section, code_area)`.
pub fn lslg(s: &[u8]) -> Option<(&str, &[u8], &[u8])> {
    if !s.starts_with(b"LSLG") {
        return None;
    }
    let k = memmem::find(s, &[0x34, 0x12, 0x76, 0x98])?;
    if k < 8 || k + 0x708 > s.len() {
        return None;
    }
    let nctl = u32::from_le_bytes([s[k - 4], s[k - 3], s[k - 2], s[k - 1]]) as usize;
    let ncode =
        u32::from_le_bytes([s[k + 0x704], s[k + 0x705], s[k + 0x706], s[k + 0x707]]) as usize;
    let c = k.checked_sub(4)?.checked_sub(ncode)?;
    if c < 4
        || u32::from_le_bytes([s[c - 4], s[c - 3], s[c - 2], s[c - 1]]) as usize != ncode
        || k + nctl > s.len()
    {
        return None;
    }
    let tag = std::str::from_utf8(s.get(4..6)?).ok()?;
    Some((tag, &s[k..k + nctl], &s[c..c + ncode]))
}

/// Parse sequential code areas and control sections in an Unreal `LSLG` ray shader.
pub fn lslg_rt_records(s: &[u8]) -> Option<Vec<(&[u8], &[u8])>> {
    let first = memmem::find(s, &CTL_NVN2)?;
    if first < 8 {
        return None;
    }
    let total_ctl =
        u32::from_le_bytes([s[first - 4], s[first - 3], s[first - 2], s[first - 1]]) as usize;
    let end = first.checked_add(total_ctl)?;
    if end > s.len() {
        return None;
    }
    let mut controls = Vec::new();
    let mut pos = first;
    while pos < end {
        if end - pos < 0x68 || s.get(pos..pos + 8) != Some(&CTL_NVN2) || s[pos + 0x56] != 8 {
            return None;
        }
        let nmeta = u32::from_le_bytes([s[pos + 0x5c], s[pos + 0x5d], s[pos + 0x5e], s[pos + 0x5f]])
            as usize;
        let pmeta = u32::from_le_bytes([s[pos + 0x60], s[pos + 0x61], s[pos + 0x62], s[pos + 0x63]])
            as usize;
        let ncode = u32::from_le_bytes([s[pos + 0x64], s[pos + 0x65], s[pos + 0x66], s[pos + 0x67]])
            as usize;
        let limit = pos
            .checked_add(pmeta)?
            .checked_add(nmeta)?
            .checked_add(16)?;
        if pmeta < 0x68 || nmeta == 0 || ncode == 0 || limit > end {
            return None;
        }
        controls.push((&s[pos..limit], ncode));
        pos = limit;
    }
    let total_code: usize = controls.iter().map(|&(_, n)| n).sum();
    let mut cpos = first.checked_sub(4)?.checked_sub(total_code)?;
    if controls.is_empty()
        || cpos < 4
        || u32::from_le_bytes([s[cpos - 4], s[cpos - 3], s[cpos - 2], s[cpos - 1]]) as usize
            != total_code
    {
        return None;
    }
    let mut records = Vec::with_capacity(controls.len());
    for (ctl, ncode) in controls {
        records.push((ctl, &s[cpos..cpos + ncode]));
        cpos += ncode;
    }
    Some(records)
}

/// Parse a Switch 2 (`SP_GLSL_SAGE` / NVN2) shader record into `(name, control, code)`.
pub fn sage_record(s: &[u8]) -> Option<(String, &[u8], &[u8])> {
    let k = memmem::find(s, &CTL_NVN2)?;
    if k < 12 || k + 0x48 > s.len() {
        return None;
    }
    let nctl = u32::from_le_bytes([s[k - 4], s[k - 3], s[k - 2], s[k - 1]]) as usize;
    let ncode = u32::from_le_bytes([s[k + 0x44], s[k + 0x45], s[k + 0x46], s[k + 0x47]]) as usize;
    let c = k.checked_sub(4)?.checked_sub(ncode)?;
    if c < 4
        || u32::from_le_bytes([s[c - 4], s[c - 3], s[c - 2], s[c - 1]]) as usize != ncode
        || k + nctl > s.len()
    {
        return None;
    }
    let head = &s[..c - 4];
    let trimmed = match head.iter().rposition(|&b| b != 0) {
        Some(idx) => &head[..=idx],
        None => &[],
    };
    let last_part = trimmed.rsplit(|&b| b == 0).next().unwrap_or(&[]);
    let name: String = last_part.iter().map(|&b| char::from(b)).collect();
    Some((name, &s[k..k + nctl], &s[c..c + ncode]))
}

/// Scan a cooked package / global shader cache for Oodle-compressed `FShaderMapResourceCode` entries.
pub fn shader_map_entries<F>(d: &[u8], mut proved: Option<F>) -> Vec<(usize, usize, usize, u8)>
where
    F: FnMut((usize, usize, usize, u8)) -> bool,
{
    let mut out = Vec::new();
    let mut end = 0usize;
    let mut pos = 0usize;
    while pos + 1 < d.len() {
        let Some(rel) = memchr::memchr(0x8c, &d[pos..]) else {
            break;
        };
        let i = pos + rel;
        pos = i + 1;
        if i + 1 >= d.len() || !matches!(d[i + 1], 0x06 | 0x0a | 0x0b | 0x0c) {
            continue;
        }
        if i < end || i < 12 {
            continue;
        }
        let count = u32::from_le_bytes([d[i - 8], d[i - 7], d[i - 6], d[i - 5]]) as usize;
        let Some(hashes) = (i - 8).checked_sub(20usize.saturating_mul(count)) else {
            continue;
        };
        if !(1..=(1 << 20)).contains(&count)
            || hashes < 4
            || u32::from_le_bytes([d[hashes - 4], d[hashes - 3], d[hashes - 2], d[hashes - 1]])
                as usize
                != count
        {
            continue;
        }
        let mut rows = Vec::with_capacity(count.min(4096));
        let mut p = i - 4;
        for _ in 0..count {
            if p + 4 > d.len() {
                break;
            }
            let n = u32::from_le_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]]) as usize;
            let Some(q) = p.checked_add(4).and_then(|v| v.checked_add(n)) else {
                break;
            };
            if n == 0 || q + 5 > d.len() {
                break;
            }
            let raw = u32::from_le_bytes([d[q], d[q + 1], d[q + 2], d[q + 3]]) as usize;
            let f = d[q + 4];
            if raw < n || raw > (1 << 28) || f > 15 {
                break;
            }
            rows.push((p + 4, n, raw, f));
            p = q + 5;
        }
        if rows.len() == count {
            let ok = match proved.as_mut() {
                Some(check) => check(rows[0]),
                None => true,
            };
            if ok {
                out.extend(rows);
                end = p;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aes256_ecb_matches_fips_197_vector() {
        let key: [u8; 32] = [
            0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
            0x0e, 0x0f, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b,
            0x1c, 0x1d, 0x1e, 0x1f,
        ];
        let ct: [u8; 16] = [
            0x8e, 0xa2, 0xb7, 0xca, 0x51, 0x67, 0x45, 0xbf, 0xea, 0xfc, 0x49, 0x90, 0x4b, 0x49,
            0x60, 0x89,
        ];
        let pt: [u8; 16] = [
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ];
        assert_eq!(aes_decrypt(&key, &ct).unwrap(), pt);
    }

    #[test]
    fn city64_matches_unreal_iostore_example() {
        // From uepak.py docstring: "global-sf_glsl_switch-sp_glsl_switch" UTF-16LE -> be76feab0415c156
        let s = "global-sf_glsl_switch-sp_glsl_switch";
        let mut utf16 = Vec::new();
        for u in s.encode_utf16() {
            utf16.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(
            city64(&utf16).to_le_bytes(),
            [0xbe, 0x76, 0xfe, 0xab, 0x04, 0x15, 0xc1, 0x56]
        );
    }
}
