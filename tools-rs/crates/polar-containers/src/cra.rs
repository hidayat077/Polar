//! Camelot archive reader (`rom:/42`, magic `CRA.`) and pure-Rust block unscrambler
//! (port of `dm/gfx/tools/cra.py` and `dm/gfx/tools/cra_unscramble.c`).

use std::io::Read;
use std::sync::OnceLock;

use flate2::read::{DeflateDecoder, GzDecoder, ZlibDecoder};
use polar_core::romfs::ReadAt;
use polar_core::{PolarError, Result};

/// Layout identifier for a CRA entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CraLayout {
    Modern,
    Layout2021,
}

/// One file entry in a Camelot CRA index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CraEntry {
    pub index: usize,
    pub path: String,
    pub size: usize,
    pub offset: u64,
    pub checksum: u32,
    pub layout: CraLayout,
}

const VARIANT_MASK: [u64; 8] = [
    0x1111_1111,
    0x2222_2223,
    0x3333_3333,
    0x4444_4445,
    0x5555_5555,
    0x6666_6667,
    0x7777_7777,
    0x8888_8889,
];

const SIZE_2021: u32 = 0xce46_2eca;
const OFF_2021: u64 = 0x46_f636_762a;
const SUM_2021: u32 = 0x1234_5678;
const KEY_A: u64 = 0x4adf_c980_eae9_731b;
const KEY_B: u64 = 0xfbcc_b4fa_c6ff_003e;

type CrcTable = [[u32; 256]; 8];

fn build_crc_table(poly: u32) -> CrcTable {
    let mut t = [[0u32; 256]; 8];
    for i in 0..256u32 {
        let mut c = i;
        for _ in 0..8 {
            c = (c >> 1) ^ if (c & 1) != 0 { poly } else { 0 };
        }
        t[0][i as usize] = c;
    }
    for k in 1..8 {
        for i in 0..256 {
            let prev = t[k - 1][i];
            t[k][i] = (prev >> 8) ^ t[0][(prev & 0xff) as usize];
        }
    }
    t
}

fn crc32_table() -> &'static CrcTable {
    static TAB: OnceLock<CrcTable> = OnceLock::new();
    TAB.get_or_init(|| build_crc_table(0xedb8_8320))
}

fn crc32c_table() -> &'static CrcTable {
    static TAB: OnceLock<CrcTable> = OnceLock::new();
    TAB.get_or_init(|| build_crc_table(0x82f6_3b78))
}

#[inline]
fn crc64(tab: &CrcTable, c: u64, v: u64) -> u64 {
    let x = c ^ v;
    let r = tab[7][(x & 0xff) as usize]
        ^ tab[6][((x >> 8) & 0xff) as usize]
        ^ tab[5][((x >> 16) & 0xff) as usize]
        ^ tab[4][((x >> 24) & 0xff) as usize]
        ^ tab[3][((x >> 32) & 0xff) as usize]
        ^ tab[2][((x >> 40) & 0xff) as usize]
        ^ tab[1][((x >> 48) & 0xff) as usize]
        ^ tab[0][((x >> 56) & 0xff) as usize];
    u64::from(r)
}

const fn rev8(b: u8) -> u8 {
    b.reverse_bits()
}

/// First up to 4 bytes of the last path element before `.` or `_`, big-endian.
pub fn stem(path: &str) -> u64 {
    let e = path.rsplit('/').next().unwrap_or(path);
    let mut n = e.len().min(4);
    if let Some(i) = e.find('.') {
        n = n.min(i);
    }
    if let Some(i) = e.find('_') {
        n = n.min(i);
    }
    let mut val = 0u64;
    for ch in e.chars().take(n) {
        val = (val << 8) | u64::from((ch as u32) & 0xff);
    }
    val
}

/// Derive the 32-bit block unscramble key for a CRA path.
pub fn key(path: &str) -> u32 {
    let tab = crc32_table();
    let k = crc64(tab, stem(path), u64::from_le_bytes(*b"UseUrSk1"));
    let a = crc64(
        tab,
        crc64(tab, 0xffff_ffff, u64::from_le_bytes(*b"Nintendo")),
        u64::from_le_bytes(*b"/CAMELOT"),
    );
    ((a ^ crc64(tab, k, u64::from_le_bytes(*b"lls4G00d")) ^ 0x0205_2636) & 0xffff_ffff) as u32
}

/// Unscramble whole 16-byte blocks in pure Rust (exact match to `cra_unscramble.c`).
/// Returns `(unscrambled_bytes, total_sum_mod_2^64)`.
pub fn unscramble(path: &str, raw: &[u8]) -> (Vec<u8>, u64) {
    let w = key(path);
    let v = (w & 7) as usize;
    let tab = if (v & 4) != 0 {
        crc32c_table()
    } else {
        crc32_table()
    };
    let mul = (u64::from(w & 0xffff_fffe) ^ VARIANT_MASK[v]) << 32 | 1;
    let n = raw.len() / 16;
    let src = usize::from((v & 2) != 0);
    let first = usize::from((v & 1) != 0);

    let mut out = vec![0u8; n * 16];
    let mut total = 0u64;
    let w64 = u64::from(w);
    let t0 = &tab[0];
    let t1 = &tab[1];
    let t2 = &tab[2];
    let t3 = &tab[3];
    let t4 = &tab[4];
    let t5 = &tab[5];
    let t6 = &tab[6];
    let t7 = &tab[7];

    for i in 0..n {
        let base = i * 16;
        let q = [
            u64::from_le_bytes([
                raw[base],
                raw[base + 1],
                raw[base + 2],
                raw[base + 3],
                raw[base + 4],
                raw[base + 5],
                raw[base + 6],
                raw[base + 7],
            ]),
            u64::from_le_bytes([
                raw[base + 8],
                raw[base + 9],
                raw[base + 10],
                raw[base + 11],
                raw[base + 12],
                raw[base + 13],
                raw[base + 14],
                raw[base + 15],
            ]),
        ];
        let s = q[src];
        let x = s ^ w64;
        let c = u64::from(
            t7[(x & 0xff) as usize]
                ^ t6[((x >> 8) & 0xff) as usize]
                ^ t5[((x >> 16) & 0xff) as usize]
                ^ t4[((x >> 24) & 0xff) as usize]
                ^ t3[((x >> 32) & 0xff) as usize]
                ^ t2[((x >> 40) & 0xff) as usize]
                ^ t1[((x >> 48) & 0xff) as usize]
                ^ t0[((x >> 56) & 0xff) as usize],
        );
        let m = c.wrapping_mul(mul);
        let e = q[src ^ 1] ^ (m >> 3);
        let mut o = [0u64; 2];
        o[first] = !(m ^ (s << 32));
        o[first ^ 1] = e;
        out[base..base + 8].copy_from_slice(&o[0].to_le_bytes());
        out[base + 8..base + 16].copy_from_slice(&o[1].to_le_bytes());
        total = total.wrapping_add(e);
    }
    (out, total)
}

fn text_end(nro: &[u8]) -> Result<usize> {
    if nro.len() < 0x28 || &nro[0x10..0x14] != b"NRO0" {
        return Err(PolarError::InvalidInput("not an NRO".to_owned()));
    }
    let end = u32::from_le_bytes([nro[0x24], nro[0x25], nro[0x26], nro[0x27]]) as usize & !3;
    if end > nro.len() {
        return Err(PolarError::InvalidInput(
            "NRO text end exceeds buffer".to_owned(),
        ));
    }
    Ok(end)
}

fn adrp_add(w: &[u32], i: usize, reg: u32) -> Option<usize> {
    let a = *w.get(i)?;
    let b = *w.get(i + 1)?;
    if (a & 0x9f00_001f) != (0x9000_0000 | reg)
        || (b & 0xffc0_03ff) != (0x9100_0000 | (reg << 5) | reg)
    {
        return None;
    }
    let mut hi = (((a >> 5) & 0x7_ffff) << 2 | ((a >> 29) & 3)) as i64;
    if (hi & (1 << 20)) != 0 {
        hi -= 1 << 21;
    }
    let addr = (((i * 4) & !0xfff) as i64) + (hi << 12) + i64::from((b >> 10) & 0xfff);
    usize::try_from(addr).ok()
}

fn decode_words(nro: &[u8], end: usize) -> Vec<u32> {
    nro[..end]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&c| u32::from_le_bytes(c))
        .collect()
}

fn index_of(nro: &[u8]) -> Result<(usize, usize, usize, Option<usize>)> {
    let end = text_end(nro)?;
    let w = decode_words(nro, end);
    let mut table = None;
    let mut count = 0usize;
    let mut sums = None;
    let mut names = None;

    if w.len() >= 6 {
        for i in 3..(w.len() - 3) {
            let c = w[i];
            if table.is_none()
                && (c & 0xffe0_fc00) == 0x78e0_d800
                && (w[i - 1] & 0xffff_ffe0) == 0x5280_0240
                && (w[i + 1] & 0xffe0_8000) == 0x1b00_0000
                && (w[i + 2] & 0xffe0_0000) == 0x5280_0000
            {
                if let Some(a) = adrp_add(&w, i - 3, (c >> 5) & 31) {
                    table = Some(a);
                    count = (((w[i + 2] >> 5) & 0xffff) / 2) as usize;
                }
            } else if sums.is_none()
                && (c & 0xffff_ffe0) == 0xd28e_6aa0
                && (w[i + 1] & 0xffff_ffe0) == 0xf2aa_aca0
            {
                for k in (i - 3)..i {
                    for reg in 0..31u32 {
                        if let Some(a) = adrp_add(&w, k, reg) {
                            sums = Some(a);
                        }
                    }
                }
            }
        }
    }

    let (Some(table), Some(sums)) = (table, sums) else {
        return Err(PolarError::InvalidInput(
            "this NRO has no CRA file table (or another layout of it)".to_owned(),
        ));
    };

    if w.len() > 5 {
        for i in 0..(w.len() - 5) {
            if (w[i] & 0xffff_fc00) == 0x39c0_0c00
                && (w[i + 1] & 0xff00_0000) == 0x3700_0000
                && (w[i + 2] & 0xffff_fc00) == 0x9240_1c00
            {
                for reg in 0..31u32 {
                    if let Some(a) = adrp_add(&w, i + 3, reg) {
                        if (w[i + 5] & 0xffe0_fc00) == 0xf860_7800 {
                            names = Some(a);
                        }
                    }
                }
            }
        }
    }

    Ok((table, count, sums, names))
}

fn index_2021(nro: &[u8]) -> Result<usize> {
    let end = text_end(nro)?;
    let w = decode_words(nro, end);
    if w.len() > 9 {
        for i in 8..(w.len() - 1) {
            if (w[i] & 0xffff_ffe0) != (0x5280_0000 | (0x2eca << 5))
                || (w[i + 1] & 0xffff_ffe0) != (0x72a0_0000 | (0xce46 << 5))
                || ((w[i] ^ w[i + 1]) & 31) != 0
            {
                continue;
            }
            for k in (i - 8)..i {
                let reg = w[k] & 31;
                if let Some(a) = adrp_add(&w, k, reg) {
                    if (w[k + 2] & 0xffe0_fc00) == 0xb8a0_7800 && ((w[k + 2] >> 5) & 31) == reg {
                        return Ok(a);
                    }
                }
            }
        }
    }
    Err(PolarError::InvalidInput(
        "this NRO has no CRA file table (or another layout of it)".to_owned(),
    ))
}

fn read_u16_le(d: &[u8], o: usize) -> Result<u16> {
    let s = d
        .get(o..o + 2)
        .ok_or_else(|| PolarError::InvalidInput(format!("CRA truncated u16 at {o:#x}")))?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn read_i16_le(d: &[u8], o: usize) -> Result<i16> {
    Ok(read_u16_le(d, o)? as i16)
}

fn read_u32_le(d: &[u8], o: usize) -> Result<u32> {
    let s = d
        .get(o..o + 4)
        .ok_or_else(|| PolarError::InvalidInput(format!("CRA truncated u32 at {o:#x}")))?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_i32_le(d: &[u8], o: usize) -> Result<i32> {
    Ok(read_u32_le(d, o)? as i32)
}

fn read_u64_le(d: &[u8], o: usize) -> Result<u64> {
    let s = d
        .get(o..o + 8)
        .ok_or_else(|| PolarError::InvalidInput(format!("CRA truncated u64 at {o:#x}")))?;
    Ok(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

fn decode_latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

/// Parsed CRA file index (modern or 2021 layout).
pub enum CraIndex<'a> {
    Modern {
        d: &'a [u8],
        table: usize,
        count: usize,
        sums: usize,
        names: Option<usize>,
    },
    Layout2021 {
        d: &'a [u8],
        table: usize,
        count: usize,
    },
}

impl<'a> CraIndex<'a> {
    /// Parse modern layout only (matching `cra.Index(nro)`).
    pub fn open_modern(nro: &'a [u8]) -> Result<Self> {
        let (table, count, sums, names) = index_of(nro)?;
        Ok(Self::Modern {
            d: nro,
            table,
            count,
            sums,
            names,
        })
    }

    /// Parse 2021 layout only (matching `cra.Index2021(nro)`).
    pub fn open_2021(nro: &'a [u8]) -> Result<Self> {
        let table = index_2021(nro)?;
        let first = read_i32_le(nro, table)?;
        if first >= 0 || (first % 4) != 0 {
            return Err(PolarError::InvalidInput(
                "the 2021 file table does not start with its records' distance".to_owned(),
            ));
        }
        let count = (-first / 4) as usize;
        Ok(Self::Layout2021 {
            d: nro,
            table,
            count,
        })
    }

    /// Auto-detect modern or 2021 layout (matching `cra.index(nro)`).
    pub fn open(nro: &'a [u8]) -> Result<Self> {
        Self::open_modern(nro).or_else(|_| Self::open_2021(nro))
    }

    fn rec_modern(d: &[u8], table: usize, count: usize, i: usize) -> Result<usize> {
        let delta = i64::from(read_i16_le(d, table + i * 2)?);
        let pos = (table as i64) + delta + (i as i64) * 18 + (count as i64) * 2;
        usize::try_from(pos)
            .map_err(|_| PolarError::InvalidInput(format!("CRA record {i} offset underflow")))
    }

    fn rec_2021(d: &[u8], table: usize, i: usize) -> Result<usize> {
        let delta = i64::from(read_i32_le(d, table + i * 4)?);
        let pos = (table as i64) - delta;
        usize::try_from(pos)
            .map_err(|_| PolarError::InvalidInput(format!("CRA2021 record {i} offset underflow")))
    }

    fn chars_2021(d: &[u8], i: usize, r: usize) -> Result<Vec<u8>> {
        let mut o = r + 0x11;
        let k = ((i & 15) + 1) as u8;
        let mut out = Vec::new();
        while o < d.len() && d[o] != 0 {
            out.push(rev8(d[o]) ^ k);
            o += 1;
        }
        if o >= d.len() {
            return Err(PolarError::InvalidInput(format!(
                "CRA2021 unterminated path in record {i}"
            )));
        }
        Ok(out)
    }

    /// List all non-empty file entries in the archive index.
    pub fn files(&self) -> Result<Vec<CraEntry>> {
        match *self {
            Self::Modern {
                d,
                table,
                count,
                sums,
                names,
            } => {
                let mut out = Vec::new();
                for i in 0..count {
                    let r = Self::rec_modern(d, table, count, i)?;
                    let size = read_u32_le(d, r + 4)? ^ 0xff00_ff00;
                    if size == 0 {
                        continue;
                    }
                    let off = (read_u64_le(d, r + 8)? & 0xff_ffff_ffff) ^ 0xff_00ff_00ff;
                    let mut need = *d.get(r + 2).ok_or_else(|| {
                        PolarError::InvalidInput("CRA truncated record".to_owned())
                    })? as usize;
                    let mut buf = vec![0u8; need];
                    if need > 0 {
                        let back = usize::from(read_u16_le(d, r)?);
                        let mut k = i.checked_sub(back).ok_or_else(|| {
                            PolarError::InvalidInput(format!("CRA prefix underflow for file {i}"))
                        })?;
                        loop {
                            let s = Self::rec_modern(d, table, count, k)?;
                            let s_need = *d.get(s + 2).ok_or_else(|| {
                                PolarError::InvalidInput("CRA truncated prefix record".to_owned())
                            })? as usize;
                            let have = need.min(s_need);
                            for j in 0..(need - have) {
                                let ch = *d.get(s + 0xd + j).ok_or_else(|| {
                                    PolarError::InvalidInput(
                                        "CRA truncated prefix chars".to_owned(),
                                    )
                                })?;
                                buf[have + j] = (k.wrapping_sub(usize::from(ch)) & 0x7f) as u8;
                            }
                            need = have;
                            if need == 0 {
                                break;
                            }
                            let sb = usize::from(read_u16_le(d, s)?);
                            k = k.checked_sub(sb).ok_or_else(|| {
                                PolarError::InvalidInput(format!(
                                    "CRA prefix chain underflow for file {i}"
                                ))
                            })?;
                        }
                    }
                    let mut o = r + 0xd;
                    while o < d.len() && d[o] != 0 {
                        buf.push((i.wrapping_sub(usize::from(d[o])) & 0x7f) as u8);
                        o += 1;
                    }
                    let sfx = *d.get(r + 3).ok_or_else(|| {
                        PolarError::InvalidInput("CRA truncated suffix".to_owned())
                    })?;
                    if sfx < 0x80 {
                        if let Some(ntab) = names {
                            let mut so = read_u64_le(d, ntab + usize::from(sfx) * 8)? as usize;
                            while so < d.len() && d[so] != 0 {
                                buf.push((sfx.wrapping_sub(d[so]) & 0x7f) as u8);
                                so += 1;
                            }
                        }
                    }
                    let raw_name = decode_latin1(&buf);
                    let mut parts: Vec<String> = Vec::new();
                    for c in raw_name.split('/') {
                        if let Some(prev) = parts.last() {
                            parts.push(c.replace('$', prev));
                        } else {
                            parts.push(c.to_owned());
                        }
                    }
                    let path = parts.join("/");
                    let checksum = read_u32_le(d, sums + i * 4)?;
                    out.push(CraEntry {
                        index: i,
                        path,
                        size: size as usize,
                        offset: off,
                        checksum,
                        layout: CraLayout::Modern,
                    });
                }
                Ok(out)
            }
            Self::Layout2021 { d, table, count } => {
                let mut out = Vec::new();
                for i in 0..count {
                    let r = Self::rec_2021(d, table, i)?;
                    let raw = read_u32_le(d, r + 4)?;
                    let size = raw ^ SIZE_2021;
                    if raw == 0 || size == 0 {
                        continue;
                    }
                    let off = (read_u64_le(d, r + 0xc)? & 0xff_ffff_ffff) ^ OFF_2021;
                    let mut need = *d.get(r + 2).ok_or_else(|| {
                        PolarError::InvalidInput("CRA2021 truncated record".to_owned())
                    })? as usize;
                    let mut buf = vec![0u8; need];
                    buf.extend_from_slice(&Self::chars_2021(d, i, r)?);
                    let mut k = i;
                    let mut cur_r = r;
                    while need > 0 {
                        let back = usize::from(read_u16_le(d, cur_r)?);
                        if back == 0 {
                            return Err(PolarError::InvalidInput(format!(
                                "file {i}: a path prefix with no record behind it"
                            )));
                        }
                        k = k.checked_sub(back).ok_or_else(|| {
                            PolarError::InvalidInput(format!("file {i}: prefix underflow"))
                        })?;
                        cur_r = Self::rec_2021(d, table, k)?;
                        let cur_need = *d.get(cur_r + 2).ok_or_else(|| {
                            PolarError::InvalidInput("CRA2021 truncated prefix".to_owned())
                        })? as usize;
                        let have = need.min(cur_need);
                        let chars = Self::chars_2021(d, k, cur_r)?;
                        let copy_len = need - have;
                        if chars.len() < copy_len {
                            return Err(PolarError::InvalidInput(format!(
                                "file {i}: prefix chars too short"
                            )));
                        }
                        buf[have..need].copy_from_slice(&chars[..copy_len]);
                        need = have;
                    }
                    let checksum = read_u32_le(d, r + 8)?;
                    out.push(CraEntry {
                        index: i,
                        path: decode_latin1(&buf),
                        size: size as usize,
                        offset: off,
                        checksum,
                        layout: CraLayout::Layout2021,
                    });
                }
                Ok(out)
            }
        }
    }
}

/// Derive the 16-byte XOR key for a CRA 2021 file path.
pub fn keys_2021(path: &str) -> Result<[u8; 16]> {
    let st = path.rfind('/').map(|p| p + 1).unwrap_or(0);
    let bytes: Vec<u8> = path.chars().map(|c| (c as u32 & 0xff) as u8).collect();
    if st >= bytes.len() {
        return Err(PolarError::InvalidInput(format!(
            "{path}: no last path element to take the key from"
        )));
    }
    let mut q = st;
    let mut kb = [0u8; 8];
    for slot in &mut kb {
        *slot = rev8(bytes[q]);
        q += 1;
        if q >= bytes.len() || bytes[q] == b'.' {
            q = st;
        }
    }
    let k = u64::from_be_bytes(kb);
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&(k ^ KEY_A).to_le_bytes());
    out[8..16].copy_from_slice(&(k ^ KEY_B).to_le_bytes());
    Ok(out)
}

/// Unscramble a CRA 2021 payload.
pub fn plain_2021(path: &str, raw: &[u8]) -> Result<Vec<u8>> {
    let ks = keys_2021(path)?;
    let mut out = Vec::with_capacity(raw.len());
    for (i, &b) in raw.iter().enumerate() {
        out.push(rev8(b ^ ks[i & 15]));
    }
    Ok(out)
}

/// Read and verify one file from a CRA archive via `ReadAt`.
pub fn read_entry<R: ReadAt + ?Sized>(reader: &R, entry: &CraEntry) -> Result<Vec<u8>> {
    match entry.layout {
        CraLayout::Layout2021 => {
            let raw = reader.read_range(entry.offset, entry.size)?;
            let plain = plain_2021(&entry.path, &raw)?;
            if plain.len() != entry.size || (crc32fast::hash(&plain) ^ SUM_2021) != entry.checksum {
                return Err(PolarError::InvalidInput(format!(
                    "{}: the checksum differs",
                    entry.path
                )));
            }
            Ok(plain)
        }
        CraLayout::Modern => {
            let aligned = (entry.size + 15) & !15;
            let raw = reader.read_range(entry.offset, aligned)?;
            let (mut plain, total) = unscramble(&entry.path, &raw);
            let got = ((total >> 32) ^ total) as u32;
            if got != entry.checksum {
                return Err(PolarError::InvalidInput(format!(
                    "{}: the checksum differs",
                    entry.path
                )));
            }
            plain.truncate(entry.size);
            Ok(plain)
        }
    }
}

/// Unscramble only the first 16-byte block of a CRA entry to inspect its magic.
pub fn head_entry<R: ReadAt + ?Sized>(reader: &R, entry: &CraEntry) -> Result<Vec<u8>> {
    match entry.layout {
        CraLayout::Layout2021 => {
            let n = entry.size.min(16);
            let raw = reader.read_range(entry.offset, n)?;
            plain_2021(&entry.path, &raw)
        }
        CraLayout::Modern => {
            let raw = reader.read_prefix_at(entry.offset, 16)?;
            Ok(unscramble(&entry.path, &raw).0)
        }
    }
}

/// Extract member slices from a Nintendo NARC container (`BTAF` + `GMIF`).
pub fn narc_members<'a>(d: &'a [u8], where_label: &str) -> Result<Vec<&'a [u8]>> {
    if d.len() < 16 || &d[..4] != b"NARC" {
        return Err(PolarError::InvalidInput(format!(
            "{where_label}: not a NARC"
        )));
    }
    let mut o = usize::from(read_u16_le(d, 0xc)?);
    let n = usize::from(read_u16_le(d, 0xe)?);
    let mut btaf = None;
    let mut gmif = None;
    for _ in 0..n {
        if o + 8 > d.len() {
            return Err(PolarError::InvalidInput(format!(
                "{where_label}: a section past the end"
            )));
        }
        let tag = &d[o..o + 4];
        let s = read_u32_le(d, o + 4)? as usize;
        if tag == b"BTAF" {
            btaf = Some(o);
        } else if tag == b"GMIF" {
            gmif = Some(o);
        }
        o = o
            .checked_add(s)
            .ok_or_else(|| PolarError::InvalidInput(format!("{where_label}: section overflow")))?;
    }
    let (Some(fat), Some(gmif_off)) = (btaf, gmif) else {
        return Err(PolarError::InvalidInput(format!(
            "{where_label}: no BTAF or GMIF"
        )));
    };
    let data = gmif_off + 8;
    let count = read_u32_le(d, fat + 8)? as usize;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let a = read_u32_le(d, fat + 12 + 8 * i)? as usize;
        let b = read_u32_le(d, fat + 16 + 8 * i)? as usize;
        let start = data.checked_add(a).ok_or_else(|| {
            PolarError::InvalidInput(format!("{where_label}: member {i} overflow"))
        })?;
        let end = data.checked_add(b).ok_or_else(|| {
            PolarError::InvalidInput(format!("{where_label}: member {i} overflow"))
        })?;
        if start > end || end > d.len() {
            return Err(PolarError::InvalidInput(format!(
                "{where_label}: member {i} past the end"
            )));
        }
        out.push(&d[start..end]);
    }
    Ok(out)
}

/// Camelot LZ decompressor (CRA kinds `0x50` and `0x60`, and `boot_nro` parts).
pub fn lz_undo(d: &[u8], mut at: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let n = d.len();
    while at < n {
        let f = d[at];
        at += 1;
        if f == 0 {
            let end = (at + 8).min(n);
            out.extend_from_slice(&d[at..end]);
            at += 8;
            continue;
        }
        let neg = f.wrapping_neg();
        for bit in (0..8).rev() {
            if ((neg >> bit) & 1) == 0 {
                if at >= n {
                    return Err(PolarError::InvalidInput(
                        "CRA LZ literal past end".to_owned(),
                    ));
                }
                out.push(d[at]);
                at += 1;
                continue;
            }
            if at + 2 > n {
                return Err(PolarError::InvalidInput(
                    "CRA LZ match header past end".to_owned(),
                ));
            }
            let lo = d[at];
            let hi = d[at + 1];
            let dist = usize::from(lo >> 4) | (usize::from(hi) << 4);
            if dist == 0 {
                return Ok(out);
            }
            let mut ln = usize::from(lo & 0xf);
            if ln > 1 {
                at += 2;
            } else if ln == 1 {
                if at + 4 > n {
                    return Err(PolarError::InvalidInput(
                        "CRA LZ long match past end".to_owned(),
                    ));
                }
                ln = usize::from(d[at + 2]) + 0x11 + (usize::from(d[at + 3]) << 8) + 0xff;
                at += 4;
            } else {
                if at + 3 > n {
                    return Err(PolarError::InvalidInput(
                        "CRA LZ medium match past end".to_owned(),
                    ));
                }
                ln = usize::from(d[at + 2]) + 0x10;
                at += 3;
            }
            if dist > out.len() {
                return Err(PolarError::InvalidInput(
                    "an LZ distance before the start".to_owned(),
                ));
            }
            let s = out.len() - dist;
            for k in 0..ln {
                let b = out[s + k];
                out.push(b);
            }
        }
    }
    Ok(out)
}

/// Unpack a CRA / NARC member according to its leading kind byte (matching `cra.undo`).
pub fn undo(d: &[u8]) -> Result<Vec<u8>> {
    if d.is_empty() {
        return Ok(Vec::new());
    }
    let k = d[0];
    if k == 0x4d && d.starts_with(b"MMMM") && d.len() >= 12 {
        let _total = read_u32_le(d, 4)?;
        let n = read_u32_le(d, 8)? as usize;
        let mut at = (12 + 4 * n + 15) & !15;
        let mut out = Vec::new();
        for i in 0..n {
            let s = read_u32_le(d, 12 + 4 * i)? as usize;
            let end = at
                .checked_add(s)
                .ok_or_else(|| PolarError::InvalidInput("CRA MMMM chunk overflow".to_owned()))?;
            let slice = d
                .get(at..end)
                .ok_or_else(|| PolarError::InvalidInput("CRA MMMM chunk past end".to_owned()))?;
            out.extend_from_slice(&undo(slice)?);
            at = at.saturating_add((s + 15) & !15);
        }
        return Ok(out);
    }
    if k == 0x94 && d.len() >= 8 {
        let usz = read_u32_le(d, 4)? as usize;
        return lz4_flex::block::decompress(&d[8..], usz)
            .map_err(|e| PolarError::InvalidInput(format!("CRA LZ4 decompress failed: {e}")));
    }
    if k == 0x5a && d.starts_with(b"Z\0\0\0") && d.len() >= 8 {
        return zstd::stream::decode_all(&d[8..])
            .map_err(|e| PolarError::InvalidInput(format!("CRA zstd decompress failed: {e}")));
    }
    if k == 0x50 && d.len() >= 8 {
        return lz_undo(d, 8);
    }
    if k == 0x60 && d.len() >= 4 {
        return lz_undo(d, 4);
    }
    if (k == 0x70 || k == 0x80) && d.len() >= 0x10 {
        return Ok(d[0x10..].to_vec());
    }
    if matches!(k, 0x00 | 0x10 | 0x20 | 0x30) && d.len() >= 0x10 {
        let src = &d[0x10..];
        let mut out = Vec::new();
        let res = if k == 0x30 {
            DeflateDecoder::new(src).read_to_end(&mut out)
        } else if src.starts_with(&[0x1f, 0x8b]) {
            GzDecoder::new(src).read_to_end(&mut out)
        } else {
            ZlibDecoder::new(src).read_to_end(&mut out)
        };
        return match res {
            Ok(_) => Ok(out),
            Err(_) => Ok(d.to_vec()),
        };
    }
    Ok(d.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_and_unscramble_deterministic() {
        let k = key("shader/font/font.fsha");
        assert_eq!(
            stem("shader/font/font.fsha"),
            u64::from_be_bytes([0, 0, 0, 0, b'f', b'o', b'n', b't'])
        );
        let block = [0x11u8; 32];
        let (out, sum) = unscramble("shader/font/font.fsha", &block);
        assert_eq!(out.len(), 32);
        assert_ne!(k, 0);
        assert_ne!(sum, 0);
    }

    #[test]
    fn lz_undo_roundtrip_literals_and_match() {
        // flag=0 -> 8 literals "ABCDEFGH", then flag=-0x80=0x80 (match on bit 7, 7 literals on bits 6..0)
        // Wait: bit 7 is match, then distance 0 terminates immediately!
        let mut enc = vec![0u8];
        enc.extend_from_slice(b"ABCDEFGH");
        // flag byte such that -f & 0xff == 0b1100_0000 -> f = 0x40
        // match 1: dist=4, ln=4 -> lo = ((4 & 0xf) << 4) | 4 = 0x44, hi = 0
        // match 2: dist=0 -> terminates
        enc.push(0x40);
        enc.extend_from_slice(&[0x44, 0x00, 0x00, 0x00]);
        let dec = lz_undo(&enc, 0).unwrap();
        assert_eq!(dec, b"ABCDEFGHEFGH");
    }

    #[test]
    fn plain_2021_self_inverse_check() {
        let orig = b"NARC\xfe\xff\x00\x01hello world 1234567890";
        let ks = keys_2021("dir/test.bin").unwrap();
        let scrambled: Vec<u8> = orig
            .iter()
            .enumerate()
            .map(|(i, &b)| rev8(b) ^ ks[i & 15])
            .collect();
        let dec = plain_2021("dir/test.bin", &scrambled).unwrap();
        assert_eq!(dec, orig);
    }
}
