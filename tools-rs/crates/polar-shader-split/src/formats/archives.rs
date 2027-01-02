//! Remaining archive and shader container extractors:
//! FromSoftware (`BHD5`/`DCX`/`BND3`), Shift/Marvelous (`PKH`/`KPKy`), MonoGame (`XNB` LZX/LZ4 + `MGFX`),
//! Snowdrop (`BERG`/`SDF` zstd & zlib), Monolith (`ARH1`/`ARH2`/`XBC1`/`HCPS`/`SLCT`), Criterion (`BND2`),
//! Heaps (`PAK`/base64), Alchemy (`IGA` LZMA), REDengine 3 (`RDHS`/`FZLC`), CryEngine (`CPCK`/LZSS),
//! phx (`PDAT`/`PMAP`), `VFS2`/early `VFS3`, `ZIP`/`VZIP`/`VIPER`, Unreal (`UE3`, `UE4/5` inline & archive),
//! Unity (`Shader`, `ComputeShader`, `TextAsset`), TT Games `ttdat_programs`, Larian `bshd_shaders`,
//! UbiArt `IPK` (`.fxb` effect files), and Bethesda `BSA` (`.fxp` shader packages).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::Cursor;

use base64::Engine as _;
use memchr::memmem;
use polar_containers::{lspk, uepak, unityfs, vfs3};
use polar_core::romfs::{ReadAt, RomFs};
use polar_core::{PolarError, Result};

use crate::formats::glslc::{adjacent_shader, fxp_shaders, glslc_shaders};
use crate::formats::nintendo::bnsh_shaders;
use crate::formats::{
    lz4_decompress_block, raw_deflate_decompress, zlib_decompress, zlib_decompress_one, zlib_peek,
    zstd_decode_single_frame, zstd_decompress, zstd_decompress_exact, zstd_peek, ScanContext,
    ZSTD_MAGIC,
};
use crate::key::{
    be_u32, be_u64, check, field_u32, field_u64, glslc_stage, le_i32, le_u16, le_u32, le_u64,
    nvn2_ctl, nvn2_stage, pixel_input_cover, skey, span, sph_stage, ShaderItem, Shaders, CS_MAGIC,
    CTL_MAGIC, GFX_MAGIC, GLSLC_MAGIC, NVN2_KEY_CTL, NV_STAGES,
};
use crate::scanner::scan_blob;

// ============================================================================
// FromSoftware (BHD5 / DCX / BND3)
// ============================================================================

pub const BHD5: &[u8; 4] = b"BHD5";
pub const DCX: &[u8; 4] = b"DCX\0";
pub const BND3: &[u8; 4] = b"BND3";

pub fn bhd5_entries(romfs: &RomFs, rel: &str) -> Result<Option<Vec<(u32, u64, usize)>>> {
    let Some(stem) = rel.strip_suffix(".bdt") else {
        return Ok(None);
    };
    let idx_rel = format!("{stem}.bhd5");
    if !romfs.exists(&idx_rel) {
        return Ok(None);
    }
    let d = romfs.read_bytes(&idx_rel)?;
    if d.get(..5) != Some(b"BHD5\xff") {
        return Err(PolarError::InvalidInput(format!(
            "{idx_rel}: not a little-endian BHD5 index"
        )));
    }
    let nb = field_u32(&d, 0x10, &idx_rel)? as usize;
    let tab = field_u64(&d, 0x18, &idx_rel)? as usize;
    let mut out = Vec::new();
    for i in 0..nb {
        let n = field_u32(&d, tab + 16 * i, &idx_rel)? as usize;
        let at = field_u64(&d, tab + 16 * i + 8, &idx_rel)? as usize;
        for j in 0..n {
            let e = at + 16 * j;
            let h = field_u32(&d, e, &idx_rel)?;
            let sz = field_u32(&d, e + 4, &idx_rel)? as usize;
            let off = field_u64(&d, e + 8, &idx_rel)?;
            out.push((h, off, sz));
        }
    }
    Ok(Some(out))
}

pub fn undcx(d: &[u8], label: &str) -> Result<Vec<u8>> {
    if d.len() < 0x4c {
        return Err(PolarError::InvalidInput(format!(
            "{label}: truncated DCX header"
        )));
    }
    let n = be_u32(d, 0x1c).unwrap_or(0) as usize;
    let csz = be_u32(d, 0x20).unwrap_or(0) as usize;
    if d.get(0x28..0x2c) != Some(b"DFLT") || d.get(0x44..0x48) != Some(b"DCA\0") {
        return Err(PolarError::InvalidInput(format!(
            "{label}: DCX method is not DFLT"
        )));
    }
    let raw = span(d, 0x4c, csz, label)?;
    let out = zlib_decompress(raw, label)?;
    if out.len() != n {
        return Err(PolarError::InvalidInput(format!(
            "{label}: DCX holds {:#x} bytes, its header says {n:#x}",
            out.len()
        )));
    }
    Ok(out)
}

pub fn bnd3_members<'a>(d: &'a [u8], label: &str) -> Result<Vec<(String, &'a [u8])>> {
    if d.len() < 0x20 {
        return Err(PolarError::InvalidInput(format!(
            "{label}: truncated BND3 header"
        )));
    }
    if (d[12] != 0x5c && d[12] != 0x7c) || d[13] != 0 {
        return Err(PolarError::InvalidInput(format!(
            "{label}: BND3 format {:#x}, big-endian {}: only formats 0x5c and 0x7c, little-endian, are known",
            d[12], d[13]
        )));
    }
    let count = le_i32(d, 0x10).unwrap_or(0).max(0) as usize;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = 0x20 + 28 * i;
        let n = field_u32(d, base + 4, label)? as usize;
        let off = field_u64(d, base + 8, label)? as usize;
        let nm = field_u32(d, base + 20, label)? as usize;
        let usz = field_u32(d, base + 24, label)? as usize;
        if n != usz {
            return Err(PolarError::InvalidInput(format!(
                "{label}: BND3 entry {i} is compressed ({n:#x} of {usz:#x} bytes)"
            )));
        }
        let s = d.get(nm..).unwrap_or(&[]);
        let z = memchr::memchr(0, s).unwrap_or(s.len());
        let (decoded, _, _) = encoding_rs::SHIFT_JIS.decode(&s[..z]);
        let norm = decoded.replace('\\', "/");
        let name = norm
            .split_once("/Source/")
            .map_or(norm.as_str(), |(_, tail)| tail)
            .to_owned();
        out.push((name, span(d, off, n, label)?));
    }
    Ok(out)
}

pub fn bdt_shaders(
    ctx: &ScanContext,
    reader: &dyn ReadAt,
    rel: &str,
    ents: &[(u32, u64, usize)],
    out: &mut Shaders,
) -> Result<()> {
    for &(h, off, n) in ents {
        ctx.cancel.check()?;
        let label = format!("/{rel}#{h:08x}");
        let mut d = reader.read_range(off, n)?;
        if d.get(..4) == Some(DCX) {
            d = undcx(&d, &label)?;
        }
        if d.get(..4) != Some(BND3) || memmem::find(&d, &GLSLC_MAGIC).is_none() {
            continue;
        }
        for (nm, b) in bnd3_members(&d, &label)? {
            if b.get(..4) == Some(&GLSLC_MAGIC) {
                out.extend_items(glslc_shaders(
                    b,
                    &format!("{label}/{nm}"),
                    true,
                    &[],
                    None,
                    None,
                )?)?;
            }
        }
    }
    Ok(())
}

// ============================================================================
// Shift / Marvelous (PKH / KPKy)
// ============================================================================

pub const PKH: &[u8; 4] = b"PKH\0";
pub const KPKY: &[u8; 4] = b"KPKy";

pub type PkhEntry = (u32, u64, usize, usize);

pub fn pkh_entries(romfs: &RomFs, rel: &str) -> Result<Option<Vec<PkhEntry>>> {
    let Some(stem) = rel.strip_suffix(".pk") else {
        return Ok(None);
    };
    let idx_rel = format!("{stem}.pkh");
    if !romfs.exists(&idx_rel) {
        return Ok(None);
    }
    let d = romfs.read_bytes(&idx_rel)?;
    if d.len() < 8 || &d[..4] != PKH {
        return Ok(None);
    }
    let count = be_u32(&d, 4).unwrap_or(0) as usize;
    if 8usize
        .checked_add(count.saturating_mul(24))
        .is_none_or(|e| e > d.len())
    {
        return Ok(None);
    }
    let mut out = Vec::new();
    for i in 0..count {
        let base = 8 + 24 * i;
        let h = be_u32(&d, base).unwrap_or(0);
        let off = u64::from_be_bytes([
            d[base + 8],
            d[base + 9],
            d[base + 10],
            d[base + 11],
            d[base + 12],
            d[base + 13],
            d[base + 14],
            d[base + 15],
        ]);
        let usz = be_u32(&d, base + 16).unwrap_or(0) as usize;
        let csz = be_u32(&d, base + 20).unwrap_or(0) as usize;
        if usz >= 0x40 {
            out.push((h, off, usz, csz));
        }
    }
    Ok(Some(out))
}

pub fn kpky_shaders(d: &[u8], label: &str, out: &mut Shaders) -> Result<()> {
    if d.len() < 12 || &d[..4] != KPKY {
        return Ok(());
    }
    let cnt = le_u32(d, 4).unwrap_or(0) as usize;
    if cnt == 0 || cnt > 256 || 12 + cnt * 8 > d.len() {
        return Ok(());
    }
    let mut blocks: Vec<Option<Vec<ShaderItem>>> = Vec::with_capacity(cnt);
    for j in 0..cnt {
        let o = le_u32(d, 12 + 4 * j).unwrap_or(0) as usize;
        let s = le_u32(d, 12 + cnt * 4 + 4 * j).unwrap_or(0) as usize;
        if s < 0x80
            || o.checked_add(s).is_none_or(|e| e > d.len())
            || d.get(o..o + 8) != Some(b"BNSH\0\0\0\0")
        {
            blocks.push(None);
            continue;
        }
        let sh = bnsh_shaders(d, o, &format!("{label}#KPKy#{j}")).unwrap_or_default();
        blocks.push(Some(sh));
    }
    let mut paired = HashSet::new();
    for p in 0..(cnt / 2) {
        if let (Some(Some(a)), Some(Some(b))) = (blocks.get(2 * p), blocks.get(2 * p + 1)) {
            if a.len() == 1 && b.len() == 1 && a[0].stage == "vs" && b[0].stage == "ps" {
                let tag = format!("{label}#KPKy#var{p}");
                out.push(tag.clone(), a[0].stage, a[0].ctl.clone(), a[0].code.clone())?;
                out.push(tag, b[0].stage, b[0].ctl.clone(), b[0].code.clone())?;
                paired.insert(2 * p);
                paired.insert(2 * p + 1);
            }
        }
    }
    for (j, sh_opt) in blocks.into_iter().enumerate() {
        if !paired.contains(&j) {
            if let Some(sh) = sh_opt {
                out.extend_items(sh)?;
            }
        }
    }
    Ok(())
}

pub fn pk_shaders(
    ctx: &ScanContext,
    reader: &dyn ReadAt,
    rel: &str,
    ents: &[(u32, u64, usize, usize)],
    out: &mut Shaders,
) -> Result<()> {
    let fsize = reader.len();
    for &(h, off, usz, csz) in ents {
        ctx.cancel.check()?;
        let rlen = if csz != 0 { csz } else { usz };
        if !(0x40..=0x400_0000).contains(&usz) || off.saturating_add(rlen as u64) > fsize {
            continue;
        }
        let peek = reader.read_range(off, rlen.min(512))?;
        let head = if csz != 0 {
            match zlib_peek(&peek, 64) {
                Some(v) => v,
                None => continue,
            }
        } else {
            peek[..peek.len().min(64)].to_vec()
        };
        if head.get(..4) != Some(KPKY) && head.get(..8) != Some(b"BNSH\0\0\0\0") {
            continue;
        }
        let raw = reader.read_range(off, rlen)?;
        let d = if csz != 0 {
            match zlib_decompress(&raw, rel) {
                Ok(v) => v,
                Err(_) => continue,
            }
        } else {
            raw
        };
        let label = format!("/{rel}#{h:08x}");
        if d.get(..4) == Some(KPKY) {
            kpky_shaders(&d, &label, out)?;
        } else if d.get(..8) == Some(b"BNSH\0\0\0\0") {
            if let Ok(items) = bnsh_shaders(&d, 0, &label) {
                out.extend_items(items)?;
            }
        }
    }
    Ok(())
}

// ============================================================================
// MonoGame XNB (LZX / LZ4) & MGFX (v5 & v8)
// ============================================================================

pub const MGFX: &[u8; 4] = b"MGFX";

const LZX_EXTRA: [u8; 50] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13, 14, 14, 15, 15, 16, 16, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17,
];
const LZX_BASE: [u32; 51] = [
    0, 1, 2, 3, 4, 6, 8, 12, 16, 24, 32, 48, 64, 96, 128, 192, 256, 384, 512, 768, 1024, 1536,
    2048, 3072, 4096, 6144, 8192, 12288, 16384, 24576, 32768, 49152, 65536, 98304, 131072, 196608,
    262144, 393216, 524288, 655360, 786432, 917504, 1048576, 1179648, 1310720, 1441792, 1572864,
    1703936, 1835008, 1966080, 2097152,
];

fn lzx_table(nsyms: usize, nbits: u32, length: &[u8]) -> Result<Vec<u16>> {
    let mut table = vec![0u16; (1usize << nbits) + nsyms * 2];
    let mut pos: usize = 0;
    let mut bit_num: u32 = 1;
    let mut table_mask: usize = 1usize << nbits;
    let mut bit_mask: usize = table_mask >> 1;
    let mut next_symbol: usize = bit_mask;

    while bit_num <= nbits {
        for (sym, &l) in length[..nsyms].iter().enumerate() {
            if u32::from(l) == bit_num {
                let leaf = pos;
                pos += bit_mask;
                if pos > table_mask {
                    return Err(PolarError::InvalidInput(
                        "LZX decode table overrun".to_owned(),
                    ));
                }
                for slot in &mut table[leaf..pos] {
                    *slot = sym as u16;
                }
            }
        }
        bit_mask >>= 1;
        bit_num += 1;
    }

    if pos != table_mask {
        for slot in &mut table[pos..table_mask] {
            *slot = 0;
        }
        pos <<= 16;
        table_mask <<= 16;
        bit_mask = 1usize << 15;
        while bit_num <= 16 {
            for (sym, &l) in length[..nsyms].iter().enumerate() {
                if u32::from(l) == bit_num {
                    let mut leaf = pos >> 16;
                    for fill in 0..(bit_num - nbits) {
                        if table[leaf] == 0 {
                            table[next_symbol << 1] = 0;
                            table[(next_symbol << 1) + 1] = 0;
                            table[leaf] = next_symbol as u16;
                            next_symbol += 1;
                        }
                        leaf = (table[leaf] as usize) << 1;
                        if ((pos >> (15 - fill)) & 1) != 0 {
                            leaf += 1;
                        }
                    }
                    table[leaf] = sym as u16;
                    pos += bit_mask;
                    if pos > table_mask {
                        return Err(PolarError::InvalidInput(
                            "LZX decode table overflow".to_owned(),
                        ));
                    }
                }
            }
            bit_mask >>= 1;
            bit_num += 1;
        }
    }
    if pos != table_mask && length[..nsyms].iter().any(|&x| x != 0) {
        return Err(PolarError::InvalidInput(
            "LZX: a bad or incomplete huffman table".to_owned(),
        ));
    }
    Ok(table)
}

pub struct LzxState {
    window_size: usize,
    window: Vec<u8>,
    posn: usize,
    r0: usize,
    r1: usize,
    r2: usize,
    main_elements: usize,
    header_read: bool,
    block_type: u32,
    block_length: usize,
    block_remaining: usize,
    intel_filesize: i32,
    intel_curpos: i32,
    intel_started: bool,
    frames_read: usize,
    main_len: Vec<u8>,
    length_len: Vec<u8>,
    main_tbl: Vec<u16>,
    length_tbl: Vec<u16>,
    al_len: [u8; 8],
    al_tbl: Vec<u16>,
}

impl LzxState {
    pub fn new(window_bits: u32) -> Self {
        let window_size = 1usize << window_bits;
        Self {
            window_size,
            window: vec![0u8; window_size],
            posn: 0,
            r0: 1,
            r1: 1,
            r2: 1,
            main_elements: 256 + ((window_bits as usize) << 1 << 3),
            header_read: false,
            block_type: 0,
            block_length: 0,
            block_remaining: 0,
            intel_filesize: 0,
            intel_curpos: 0,
            intel_started: false,
            frames_read: 0,
            main_len: vec![0u8; 256 + 50 * 8 + 64],
            length_len: vec![0u8; 250 + 64],
            main_tbl: Vec::new(),
            length_tbl: Vec::new(),
            al_len: [0u8; 8],
            al_tbl: Vec::new(),
        }
    }

    pub fn decompress(&mut self, src: &[u8], outlen: usize) -> Result<Vec<u8>> {
        struct Bits<'a> {
            d: &'a [u8],
            ip: usize,
            bb: u64,
            bl: u32,
        }
        impl<'a> Bits<'a> {
            fn ensure(&mut self, n: u32) {
                while self.bl < n {
                    let word = if self.ip + 1 < self.d.len() {
                        u64::from(self.d[self.ip]) | (u64::from(self.d[self.ip + 1]) << 8)
                    } else {
                        0
                    };
                    self.bb = (self.bb << 16) | word;
                    self.bl += 16;
                    self.ip += 2;
                }
            }
            fn remove(&mut self, n: u32) {
                self.bl -= n;
                if self.bl == 0 {
                    self.bb = 0;
                } else if self.bl < 64 {
                    self.bb &= (1u64 << self.bl) - 1;
                }
            }
            fn read(&mut self, n: u32) -> u32 {
                if n == 0 {
                    return 0;
                }
                self.ensure(n);
                let v = (self.bb >> (self.bl - n)) as u32;
                self.remove(n);
                v
            }
            fn huffsym(
                &mut self,
                table: &[u16],
                nbits: u32,
                maxsyms: usize,
                lens: &[u8],
            ) -> Result<usize> {
                self.ensure(16);
                let idx = (self.bb >> (self.bl - nbits)) as usize;
                let mut i = table[idx] as usize;
                if i >= maxsyms {
                    let mut k = 0u32;
                    loop {
                        if self.bl < nbits + 1 + k {
                            return Err(PolarError::InvalidInput(
                                "LZX: a huffman code longer than the bitstream".to_owned(),
                            ));
                        }
                        let bit = ((self.bb >> (self.bl - nbits - 1 - k)) & 1) as usize;
                        i = (i << 1) | bit;
                        k += 1;
                        i = *table.get(i).ok_or_else(|| {
                            PolarError::InvalidInput("LZX huffman table out of bounds".to_owned())
                        })? as usize;
                        if i < maxsyms {
                            break;
                        }
                    }
                }
                self.remove(u32::from(lens[i]));
                Ok(i)
            }
            fn read_lens(&mut self, lens: &mut [u8], first: usize, last: usize) -> Result<()> {
                let mut pre_len = [0u8; 20];
                for slot in &mut pre_len {
                    *slot = self.read(4) as u8;
                }
                let pre = lzx_table(20, 6, &pre_len)?;
                let mut x = first;
                while x < last {
                    let z = self.huffsym(&pre, 6, 20, &pre_len)?;
                    if z == 17 {
                        let y = self.read(4) as usize + 4;
                        for _ in 0..y {
                            if x < lens.len() {
                                lens[x] = 0;
                            }
                            x += 1;
                        }
                    } else if z == 18 {
                        let y = self.read(5) as usize + 20;
                        for _ in 0..y {
                            if x < lens.len() {
                                lens[x] = 0;
                            }
                            x += 1;
                        }
                    } else if z == 19 {
                        let y = self.read(1) as usize + 4;
                        let z2 = self.huffsym(&pre, 6, 20, &pre_len)? as i32;
                        let mut val = i32::from(lens[x]) - z2;
                        if val < 0 {
                            val += 17;
                        }
                        for _ in 0..y {
                            if x < lens.len() {
                                lens[x] = val as u8;
                            }
                            x += 1;
                        }
                    } else {
                        let mut val = i32::from(lens[x]) - z as i32;
                        if val < 0 {
                            val += 17;
                        }
                        lens[x] = val as u8;
                        x += 1;
                    }
                }
                Ok(())
            }
        }

        let mut bits = Bits {
            d: src,
            ip: 0,
            bb: 0,
            bl: 0,
        };
        let mut togo = outlen;
        if !self.header_read {
            if bits.read(1) != 0 {
                self.intel_filesize = ((bits.read(16) << 16) | bits.read(16)) as i32;
            }
            self.header_read = true;
        }
        while togo > 0 {
            if self.block_remaining == 0 {
                if self.block_type == 3 {
                    if (self.block_length & 1) != 0 {
                        bits.ip += 1;
                    }
                    bits.bb = 0;
                    bits.bl = 0;
                }
                self.block_type = bits.read(3);
                self.block_length = ((bits.read(16) << 8) | bits.read(8)) as usize;
                self.block_remaining = self.block_length;
                if self.block_type == 2 {
                    for slot in &mut self.al_len {
                        *slot = bits.read(3) as u8;
                    }
                    self.al_tbl = lzx_table(8, 7, &self.al_len)?;
                }
                if self.block_type == 1 || self.block_type == 2 {
                    bits.read_lens(&mut self.main_len, 0, 256)?;
                    bits.read_lens(&mut self.main_len, 256, self.main_elements)?;
                    self.main_tbl = lzx_table(256 + 50 * 8, 12, &self.main_len)?;
                    if self.main_len[0xe8] != 0 {
                        self.intel_started = true;
                    }
                    bits.read_lens(&mut self.length_len, 0, 249)?;
                    self.length_tbl = lzx_table(250, 12, &self.length_len)?;
                } else if self.block_type == 3 {
                    self.intel_started = true;
                    bits.ensure(16);
                    if bits.bl > 16 {
                        bits.ip = bits.ip.saturating_sub(2);
                    }
                    self.r0 = le_u32(src, bits.ip).unwrap_or(0) as usize;
                    self.r1 = le_u32(src, bits.ip + 4).unwrap_or(0) as usize;
                    self.r2 = le_u32(src, bits.ip + 8).unwrap_or(0) as usize;
                    bits.ip += 12;
                } else {
                    return Err(PolarError::InvalidInput(format!(
                        "LZX: block type {}",
                        self.block_type
                    )));
                }
            }
            if bits.ip > src.len() && (bits.ip > src.len() + 2 || bits.bl < 16) {
                return Err(PolarError::InvalidInput(
                    "LZX: the block ended early".to_owned(),
                ));
            }
            let mut this_run = self.block_remaining.min(togo);
            togo -= this_run;
            self.block_remaining -= this_run;
            self.posn &= self.window_size - 1;
            if self.posn + this_run > self.window_size {
                return Err(PolarError::InvalidInput(
                    "LZX: a run straddles the window".to_owned(),
                ));
            }
            let mut posn = self.posn;
            if self.block_type == 3 {
                if bits.ip + this_run > src.len() {
                    return Err(PolarError::InvalidInput(
                        "LZX: the uncompressed block runs past the block".to_owned(),
                    ));
                }
                self.window[posn..posn + this_run]
                    .copy_from_slice(&src[bits.ip..bits.ip + this_run]);
                bits.ip += this_run;
                posn += this_run;
            } else {
                while this_run > 0 {
                    let main_element =
                        bits.huffsym(&self.main_tbl, 12, 256 + 50 * 8, &self.main_len)?;
                    if main_element < 256 {
                        self.window[posn] = main_element as u8;
                        posn += 1;
                        this_run -= 1;
                        continue;
                    }
                    let me = main_element - 256;
                    let mut match_length = me & 7;
                    if match_length == 7 {
                        match_length +=
                            bits.huffsym(&self.length_tbl, 12, 250, &self.length_len)?;
                    }
                    match_length += 2;
                    let slot = me >> 3;
                    let match_offset = if slot > 2 {
                        let off = if self.block_type == 2 {
                            let extra = u32::from(LZX_EXTRA[slot]);
                            let base = (LZX_BASE[slot] - 2) as usize;
                            if extra > 3 {
                                base + ((bits.read(extra - 3) as usize) << 3)
                                    + bits.huffsym(&self.al_tbl, 7, 8, &self.al_len)?
                            } else if extra == 3 {
                                base + bits.huffsym(&self.al_tbl, 7, 8, &self.al_len)?
                            } else if extra > 0 {
                                base + bits.read(extra) as usize
                            } else {
                                1
                            }
                        } else if slot != 3 {
                            (LZX_BASE[slot] - 2) as usize
                                + bits.read(u32::from(LZX_EXTRA[slot])) as usize
                        } else {
                            1
                        };
                        self.r2 = self.r1;
                        self.r1 = self.r0;
                        self.r0 = off;
                        off
                    } else if slot == 0 {
                        self.r0
                    } else if slot == 1 {
                        std::mem::swap(&mut self.r0, &mut self.r1);
                        self.r0
                    } else {
                        std::mem::swap(&mut self.r0, &mut self.r2);
                        self.r0
                    };
                    if posn + match_length > self.window_size {
                        return Err(PolarError::InvalidInput(
                            "LZX: a match overruns the window".to_owned(),
                        ));
                    }
                    if match_length > this_run {
                        return Err(PolarError::InvalidInput(
                            "LZX: match exceeds run".to_owned(),
                        ));
                    }
                    this_run -= match_length;
                    let dst = posn;
                    posn += match_length;
                    let src_idx = if dst >= match_offset {
                        dst - match_offset
                    } else {
                        self.window_size + dst - match_offset
                    };
                    if match_offset >= match_length && src_idx + match_length <= self.window_size {
                        self.window
                            .copy_within(src_idx..src_idx + match_length, dst);
                    } else {
                        for i in 0..match_length {
                            let b = self.window[(src_idx + i) % self.window_size];
                            self.window[dst + i] = b;
                        }
                    }
                }
            }
            self.posn = posn;
        }

        let end_w = if self.posn == 0 {
            self.window_size
        } else {
            self.posn
        };
        let start_w = end_w - outlen;
        let mut out = self.window[start_w..end_w].to_vec();
        self.frames_read += 1;
        if self.frames_read <= 32768 && self.intel_filesize != 0 {
            if outlen <= 6 || !self.intel_started {
                self.intel_curpos = self.intel_curpos.wrapping_add(outlen as i32);
            } else {
                let mut curpos = self.intel_curpos;
                let filesize = self.intel_filesize;
                self.intel_curpos = curpos.wrapping_add(outlen as i32);
                let mut pos = 0usize;
                let end = outlen - 10;
                while pos < end {
                    let b = out[pos];
                    pos += 1;
                    if b != 0xe8 {
                        curpos += 1;
                        continue;
                    }
                    let abs_off = le_i32(&out, pos).unwrap_or(0);
                    if abs_off >= -curpos && abs_off < filesize {
                        let rel_off = if abs_off >= 0 {
                            abs_off - curpos
                        } else {
                            abs_off + filesize
                        };
                        out[pos..pos + 4].copy_from_slice(&rel_off.to_le_bytes());
                    }
                    pos += 4;
                    curpos += 5;
                }
            }
        }
        Ok(out)
    }
}

pub fn xnb_decompress(d: &[u8], first_block: bool) -> Result<Vec<u8>> {
    if d.len() < 14 {
        return Err(PolarError::InvalidInput("XNB truncated header".to_owned()));
    }
    let file_size = le_u32(d, 6).unwrap_or(0) as usize;
    let dec_size = le_u32(d, 10).unwrap_or(0) as usize;
    let body = span(d, 14, file_size.saturating_sub(14), "XNB body")?;
    if (d[5] & 0x80) != 0 {
        let mut st = LzxState::new(16);
        let mut out = Vec::with_capacity(dec_size.min(16 << 20));
        let mut p = 0usize;
        while out.len() < dec_size && p < body.len() {
            let hi = body[p];
            p += 1;
            let (dst_size, src_size) = if hi == 0xff {
                if p + 4 > body.len() {
                    break;
                }
                let ds = (usize::from(body[p]) << 8) | usize::from(body[p + 1]);
                let ss = (usize::from(body[p + 2]) << 8) | usize::from(body[p + 3]);
                p += 4;
                (ds, ss)
            } else {
                if p >= body.len() {
                    break;
                }
                let ss = (usize::from(hi) << 8) | usize::from(body[p]);
                p += 1;
                (0x8000usize, ss)
            };
            if src_size == 0 || dst_size == 0 || p + src_size > body.len() {
                break;
            }
            out.extend_from_slice(&st.decompress(&body[p..p + src_size], dst_size)?);
            p += src_size;
            if first_block {
                break;
            }
        }
        return Ok(out);
    }
    if (d[5] & 0x40) != 0 {
        return lz4_decompress_block(body, dec_size, None, "XNB LZ4");
    }
    Ok(d[14..].to_vec())
}

struct NetReader<'a> {
    d: &'a [u8],
    p: usize,
}
impl<'a> NetReader<'a> {
    fn u8(&mut self) -> Option<u8> {
        let b = *self.d.get(self.p)?;
        self.p += 1;
        Some(b)
    }
    fn u32(&mut self) -> Option<u32> {
        let v = le_u32(self.d, self.p)?;
        self.p += 4;
        Some(v)
    }
    fn raw(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.p.checked_add(n)?;
        let s = self.d.get(self.p..end)?;
        self.p = end;
        Some(s)
    }
    fn str_bytes(&mut self) -> Option<&'a [u8]> {
        let mut n = 0usize;
        let mut sh = 0u32;
        loop {
            let b = self.u8()?;
            n |= usize::from(b & 0x7f) << sh;
            sh += 7;
            if b < 0x80 {
                return self.raw(n);
            }
            if sh >= 35 {
                return None;
            }
        }
    }
}

pub fn mgfx_effect(d: &[u8], p: usize, label: &str) -> Result<Option<Vec<ShaderItem>>> {
    let ver = d.get(p + 4).copied();
    let v5 = ver == Some(5);
    if ver != Some(8) && !v5 {
        return Ok(None);
    }
    let mut r = NetReader {
        d,
        p: p + if v5 { 6 } else { 10 },
    };
    let Some(ncb) = r.u8() else {
        return Ok(None);
    };
    for _ in 0..ncb {
        if !v5 && r.str_bytes().is_none() {
            return Ok(None);
        }
        if r.raw(2).is_none() {
            return Ok(None);
        }
        let Some(cnt) = r.u8() else {
            return Ok(None);
        };
        if r.raw(3 * usize::from(cnt)).is_none() {
            return Ok(None);
        }
    }
    let magic_ok = if v5 {
        d.get(r.p + 6..r.p + 10) == Some(&GLSLC_MAGIC)
    } else {
        d.get(r.p + 10..r.p + 14) == Some(&CTL_MAGIC)
    };
    if !magic_ok {
        return Ok(None);
    }

    let check_no_annotations = |r: &mut NetReader<'_>| -> Result<()> {
        let a = r.u8().ok_or_else(|| {
            PolarError::InvalidInput(format!("{label} MGFX @{p:#x}: truncated annotations"))
        })?;
        if a != 0 {
            return Err(PolarError::InvalidInput(format!(
                "{label} MGFX @{p:#x}: annotations (MonoGame writes none)"
            )));
        }
        Ok(())
    };

    let nsh = r.u8().unwrap_or(0) as usize;
    let mut out = Vec::with_capacity(nsh);
    for i in 0..nsh {
        let vs = r.u8().ok_or_else(|| {
            PolarError::InvalidInput(format!("{label} MGFX @{p:#x}: truncated shader {i}"))
        })?;
        let n = r.u32().ok_or_else(|| {
            PolarError::InvalidInput(format!("{label} MGFX @{p:#x}: truncated shader {i}"))
        })? as usize;
        if r.p.checked_add(n).is_none_or(|e| e > d.len()) {
            if label.ends_with(".xnb") {
                return Err(PolarError::InvalidInput(format!(
                    "{label} MGFX @{p:#x}: shader {i} claims {n:#x} bytes past the end of the file"
                )));
            }
            return Ok(None);
        }
        let Some(bc) = r.raw(n) else {
            return Ok(None);
        };
        let (st, ctl, code) = if v5 {
            let g = glslc_shaders(
                bc,
                &format!("{label} MGFX @{p:#x} shader {i}"),
                false,
                &[],
                None,
                None,
            )?;
            if vs > 1
                || g.len() != 1
                || bc.get(..4) != Some(&GLSLC_MAGIC)
                || le_u32(bc, 0x44).map(|v| v as usize) != Some(n)
            {
                return Err(PolarError::InvalidInput(format!(
                    "{label} MGFX @{p:#x} shader {i}: {n:#x} bytes, not one GLSLC output of one stage"
                )));
            }
            let item = &g[0];
            (item.stage, item.ctl.clone(), item.code.clone())
        } else {
            let nctl = le_u32(bc, 0).unwrap_or(0) as usize;
            let ncode = if 8 + nctl <= n {
                le_u32(bc, 4 + nctl).unwrap_or(0) as usize
            } else {
                usize::MAX
            };
            if vs > 1 || 8usize.checked_add(nctl).and_then(|x| x.checked_add(ncode)) != Some(n) {
                return Err(PolarError::InvalidInput(format!(
                    "{label} MGFX @{p:#x} shader {i}: {n:#x} bytes, not a control section and a code area"
                )));
            }
            let ctl = bc[4..4 + nctl].to_vec();
            let code = bc[8 + nctl..].to_vec();
            let st = if code.get(..4) == Some(&GFX_MAGIC) {
                sph_stage(&code)
            } else {
                None
            };
            let expected = if vs == 1 { "vs" } else { "ps" };
            if st != Some(expected) {
                return Err(PolarError::InvalidInput(format!(
                    "{label} MGFX @{p:#x} shader {i}: the SPH stage is {st:?}, the effect says {}",
                    if vs == 1 { "vertex" } else { "pixel" }
                )));
            }
            (expected, ctl, code)
        };
        let expected = if vs == 1 { "vs" } else { "ps" };
        if st != expected {
            return Err(PolarError::InvalidInput(format!(
                "{label} MGFX @{p:#x} shader {i}: the SPH stage is {st}, the effect says {}",
                if vs == 1 { "vertex" } else { "pixel" }
            )));
        }
        if let Some(why) = check(st, &ctl, &code) {
            return Err(PolarError::InvalidInput(format!(
                "{label} MGFX @{p:#x} shader {i}: {why}"
            )));
        }
        out.push(ShaderItem {
            where_label: format!("{label}#MGFX@{p:#x}#{i}"),
            stage: st,
            ctl,
            code,
        });

        let nsamp = r.u8().unwrap_or(0);
        for _ in 0..nsamp {
            r.raw(3);
            if r.u8().unwrap_or(0) != 0 {
                if v5 {
                    return Err(PolarError::InvalidInput(format!(
                        "{label} MGFX @{p:#x} shader {i}: a sampler state (none in the version 5 effects seen)"
                    )));
                }
                r.raw(20);
            }
            if !v5 {
                r.str_bytes();
            }
            r.u8();
        }
        let ncb_idx = r.u8().unwrap_or(0) as usize;
        r.raw(ncb_idx);
        if !v5 {
            let nattr = r.u8().unwrap_or(0);
            for _ in 0..nattr {
                r.str_bytes();
                r.raw(4);
            }
        }
    }

    fn skip_params(r: &mut NetReader<'_>, label: &str, p: usize) -> Result<usize> {
        let n = r.u8().ok_or_else(|| {
            PolarError::InvalidInput(format!("{label} MGFX @{p:#x}: truncated params"))
        })? as usize;
        for _ in 0..n {
            let hdr = r.raw(2).ok_or_else(|| {
                PolarError::InvalidInput(format!("{label} MGFX @{p:#x}: truncated param"))
            })?;
            let typ = hdr[1];
            r.str_bytes();
            r.str_bytes();
            if r.u8().unwrap_or(0) != 0 {
                return Err(PolarError::InvalidInput(format!(
                    "{label} MGFX @{p:#x}: annotations (MonoGame writes none)"
                )));
            }
            let rows = r.u8().unwrap_or(0) as usize;
            let cols = r.u8().unwrap_or(0) as usize;
            let nested = skip_params(r, label, p)? + skip_params(r, label, p)?;
            if nested > 0 {
                continue;
            }
            if matches!(typ, 1..=3) {
                r.raw(4 * rows * cols);
            } else if typ == 4 {
                r.str_bytes();
            }
        }
        Ok(n)
    }

    skip_params(&mut r, label, p)?;
    let ntech = r.u8().unwrap_or(0);
    for _ in 0..ntech {
        r.str_bytes();
        check_no_annotations(&mut r)?;
        let npass = r.u8().unwrap_or(0);
        for _ in 0..npass {
            r.str_bytes();
            check_no_annotations(&mut r)?;
            let v = r.u8().unwrap_or(255) as usize;
            let f = r.u8().unwrap_or(255) as usize;
            if (v != 255 && v >= out.len()) || (f != 255 && f >= out.len()) {
                return Err(PolarError::InvalidInput(format!(
                    "{label} MGFX @{p:#x}: a pass names shader {v} / {f} of {}",
                    out.len()
                )));
            }
            for st_len in [18usize, 25, 12] {
                if r.u8().unwrap_or(0) != 0 {
                    r.raw(st_len);
                }
            }
        }
    }
    if r.p > d.len() || (label.ends_with(".xnb") && d[r.p..].iter().any(|&b| b != 0)) {
        return Err(PolarError::InvalidInput(format!(
            "{label} MGFX @{p:#x}: the effect ends at {:#x}, the file at {:#x}",
            r.p,
            d.len()
        )));
    }
    Ok(Some(out))
}

pub fn mgfx_shaders(d: &[u8], label: &str, offsets: Option<&[usize]>) -> Result<Vec<ShaderItem>> {
    let mut out = Vec::new();
    let owned: Vec<usize>;
    let cands: &[usize] = match offsets {
        Some(o) => o,
        None => {
            owned = memmem::find_iter(d, MGFX).collect();
            &owned
        }
    };
    for &at in cands {
        if let Some(items) = mgfx_effect(d, at, label)? {
            out.extend(items);
        }
    }
    if label.ends_with(".xnb")
        && memmem::find(&d[..d.len().min(0x200)], b"EffectReader").is_some()
        && out.is_empty()
    {
        return Err(PolarError::InvalidInput(format!(
            "{label}: an XNB effect without an MGFX version 5 or 8 effect of NVN shaders"
        )));
    }
    Ok(out)
}

// ============================================================================
// Snowdrop (BERG / SDF zstd & zlib)
// ============================================================================

const SDF_D4: [u8; 4] = [0xd4, 0x00, 0xcd, 0xab];
const SDF_CHUNK: usize = 0x10000;

fn is_snowdrop_record_magic(b: &[u8]) -> bool {
    b.len() >= 4 && (b[0] == 0xc5 || b[0] == 0xc6) && b[1] == 0x00 && b[2] == 0xcd && b[3] == 0xab
}

fn snowdrop_wrapped(d: &[u8], label: &str) -> Result<Vec<(usize, usize, Vec<u8>)>> {
    let mut out = Vec::new();
    for h in memmem::find_iter(d, &ZSTD_MAGIC) {
        let probe = &d[h..d.len().min(h + 0x40000)];
        let Some(head) = zstd_peek(probe, 20) else {
            continue;
        };
        if head.len() != 20 || !is_snowdrop_record_magic(&head) {
            continue;
        }
        let (raw, consumed) = zstd_decode_single_frame(
            &d[h..],
            64 << 20,
            &format!("{label} Snowdrop chunk @{h:#x}"),
        )?;
        out.push((h, h + consumed, raw));
    }
    Ok(out)
}

fn scan_snowdrop_ctls(raw: &[u8], label: &str, tag: &str, h: usize, out: &mut Vec<ShaderItem>) {
    for c in memmem::find_iter(raw, &CTL_MAGIC) {
        if c + 0x708 > raw.len() {
            continue;
        }
        let nc = le_u32(raw, c + 0x20).unwrap_or(0) as usize;
        let nk = le_u32(raw, c + 0x704).unwrap_or(0) as usize;
        if nc < 0x760 || (nc & 3) != 0 || nk < 0x34 || c + nc + nk > raw.len() {
            continue;
        }
        let ctl = &raw[c..c + nc];
        let code = &raw[c + nc..c + nc + nk];
        if let Some(st) = glslc_stage(ctl, code) {
            if check(st, ctl, code).is_none() {
                out.push(ShaderItem {
                    where_label: format!("{label}#{tag}@{h:#x}:{c:#x}"),
                    stage: st,
                    ctl: ctl.to_vec(),
                    code: code.to_vec(),
                });
            }
        }
    }
}

pub fn snowdrop_sdf_zlib_shaders(d: &[u8], label: &str) -> Vec<ShaderItem> {
    let mut out = Vec::new();
    let mut skip = 0usize;
    let mut h = 0usize;
    while h + 2 <= d.len() {
        if h < skip {
            h = skip;
            continue;
        }
        let b0 = d[h];
        if (b0 & 0xf) != 8 || b0 > 0x78 || ((u16::from(b0) << 8) | u16::from(d[h + 1])) % 31 != 0 {
            h += 1;
            continue;
        }
        let probe = &d[h..d.len().min(h + 256)];
        let Some(head) = zlib_peek(probe, 4) else {
            h += 1;
            continue;
        };
        if head.as_slice() != SDF_D4 {
            h += 1;
            continue;
        }
        let Some((mut raw, consumed)) = zlib_decompress_one(&d[h..], 1 << 23) else {
            h += 1;
            continue;
        };
        let mut p = h + consumed;
        if raw.len() == SDF_CHUNK && raw.len() >= 20 {
            let want = le_u32(&raw, 12).unwrap_or(0) as usize + 20;
            if want > SDF_CHUNK && want <= (1 << 23) {
                while raw.len() < want && p < d.len() {
                    let Some((nxt, nc)) = zlib_decompress_one(&d[p..], want - raw.len()) else {
                        break;
                    };
                    raw.extend_from_slice(&nxt);
                    p += nc;
                }
            }
        }
        skip = p;
        scan_snowdrop_ctls(&raw, label, "SDFZLIB", h, &mut out);
        h = p;
    }
    out
}

pub fn snowdrop_shaders(d: &[u8], label: &str, wrapped: bool) -> Result<Vec<ShaderItem>> {
    let chunks = if wrapped {
        snowdrop_wrapped(d, label)?
    } else {
        Vec::new()
    };
    let mut out = Vec::new();
    let mut ci = 0usize;
    for pos in memmem::find_iter(d, &[0x00, 0xcd, 0xab]) {
        if pos == 0 {
            continue;
        }
        let h = pos - 1;
        if d[h] != 0xc5 && d[h] != 0xc6 {
            continue;
        }
        while ci < chunks.len() && h >= chunks[ci].1 {
            ci += 1;
        }
        if ci < chunks.len() && h >= chunks[ci].0 {
            continue;
        }
        if h + 24 > d.len() {
            continue;
        }
        let is_zstd = d[h] == 0xc6;
        if is_zstd {
            if d[h + 20..h + 24] != ZSTD_MAGIC {
                continue;
            }
        } else if (d[h + 20] & 0xf) != 8
            || ((u16::from(d[h + 20]) << 8) | u16::from(d[h + 21])) % 31 != 0
        {
            continue;
        }
        let nraw = le_u32(d, h + 12).unwrap_or(0) as usize;
        let nstored = le_u32(d, h + 16).unwrap_or(0) as usize;
        if nstored == 0 || h + 20 + nstored > d.len() {
            return Err(PolarError::InvalidInput(format!(
                "{label} Snowdrop record @{h:#x}: stored bytes out of bounds"
            )));
        }
        let stored = &d[h + 20..h + 20 + nstored];
        let raw = if is_zstd {
            zstd_decompress(stored, &format!("{label} Snowdrop record @{h:#x}"))?
        } else {
            zlib_decompress(stored, &format!("{label} Snowdrop record @{h:#x}"))?
        };
        if raw.len() != nraw {
            return Err(PolarError::InvalidInput(format!(
                "{label} Snowdrop record @{h:#x}: expected {nraw} raw bytes, got {}",
                raw.len()
            )));
        }
        scan_snowdrop_ctls(&raw, label, "SNOWDROP", h, &mut out);
    }
    for (h, _, raw) in chunks {
        out.extend(snowdrop_shaders(
            &raw,
            &format!("{label}#SDFZSTD@{h:#x}"),
            false,
        )?);
    }
    if wrapped {
        out.extend(snowdrop_sdf_zlib_shaders(d, label));
    }
    Ok(out)
}

// ============================================================================
// Monolith (ARH1 / ARH2 / XBC1 / cmp\0zlib / HCPS / SLCT)
// ============================================================================

pub const SLCT_MAGIC: &[u8; 8] = b"SLCT\x03\x10\0\0";

pub fn arh_entries(d: &[u8]) -> Result<Vec<(String, u64, usize)>> {
    if d.get(..4) == Some(b"arh2") {
        if d.len() < 16 {
            return Err(PolarError::InvalidInput(
                "ARH2: truncated header".to_owned(),
            ));
        }
        let count = le_u32(d, 4).unwrap_or(0) as usize;
        let align = le_u32(d, 8).unwrap_or(0) as u64;
        if align == 0 || (align & (align - 1)) != 0 {
            return Err(PolarError::InvalidInput(
                "ARH2: invalid file alignment".to_owned(),
            ));
        }
        if count > (d.len() - 16) / 16 {
            return Err(PolarError::InvalidInput(
                "ARH2: index table out of bounds".to_owned(),
            ));
        }
        let mut out = Vec::new();
        let mut off = 0u64;
        for i in 0..count {
            let base = 16 + i * 16;
            let key = le_u64(d, base).unwrap_or(0);
            let size = le_u32(d, base + 8).unwrap_or(0) as usize;
            if size > 0 {
                out.push((format!("/#{key:016x}"), off, size));
            }
            off = (off + size as u64 + align - 1) & !(align - 1);
        }
        return Ok(out);
    }
    if d.len() < 48 || d.get(..4) != Some(b"arh1") {
        return Ok(Vec::new());
    }
    let count = le_u32(d, 8).unwrap_or(0) as usize;
    let so = le_u32(d, 12).unwrap_or(0) as usize;
    let sn = le_u32(d, 16).unwrap_or(0) as usize;
    let no = le_u32(d, 20).unwrap_or(0) as usize;
    let nn = le_u32(d, 24).unwrap_or(0) as usize;
    let fo = le_u32(d, 28).unwrap_or(0) as usize;
    let fn_cnt = le_u32(d, 32).unwrap_or(0) as usize;
    let key_word = le_u32(d, 36).unwrap_or(0);
    if nn != count * 8
        || so.checked_add(sn).is_none_or(|e| e > d.len())
        || no.checked_add(nn).is_none_or(|e| e > d.len())
        || fo.checked_add(fn_cnt * 24).is_none_or(|e| e > d.len())
    {
        return Err(PolarError::InvalidInput(
            "ARH1: index table out of bounds".to_owned(),
        ));
    }
    let key = (key_word ^ 0xf3f3_5353).to_le_bytes();
    let dec = |o: usize, n: usize| -> Vec<u8> {
        let mut out = Vec::with_capacity(n);
        let full = n & !3;
        for (i, &v) in d[o..o + full].iter().enumerate() {
            out.push(v ^ key[i & 3]);
        }
        out.extend_from_slice(&d[o + full..o + n]);
        out
    };
    let strings = dec(so, sn);
    let nodes_raw = dec(no, nn);
    let mut nodes = Vec::with_capacity(count);
    for i in 0..count {
        nodes.push((
            le_i32(&nodes_raw, 8 * i).unwrap_or(0),
            le_i32(&nodes_raw, 8 * i + 4).unwrap_or(0),
        ));
    }
    let mut names: BTreeMap<u32, String> = BTreeMap::new();
    for (i, &(nxt, prev)) in nodes.iter().enumerate() {
        if nxt >= 0 || prev < 0 {
            continue;
        }
        let off = (-nxt) as usize;
        let Some(tail) = strings.get(off..) else {
            return Err(PolarError::InvalidInput(
                "ARH1: invalid path suffix".to_owned(),
            ));
        };
        let Some(rel_end) = memchr::memchr(0, tail) else {
            return Err(PolarError::InvalidInput(
                "ARH1: invalid path suffix".to_owned(),
            ));
        };
        let end = off + rel_end;
        if end + 5 > strings.len() || !strings[off..end].is_ascii() {
            return Err(PolarError::InvalidInput(
                "ARH1: invalid path suffix".to_owned(),
            ));
        }
        let fid = le_u32(&strings, end + 1).unwrap_or(0);
        let mut prefix = Vec::new();
        let mut cur = i;
        let mut seen = HashSet::new();
        while cur != 0 {
            if !seen.insert(cur) || cur >= nodes.len() {
                return Err(PolarError::InvalidInput(
                    "ARH1: invalid path trie".to_owned(),
                ));
            }
            let parent_i = nodes[cur].1;
            if parent_i < 0 || parent_i as usize >= nodes.len() {
                return Err(PolarError::InvalidInput(
                    "ARH1: invalid path parent".to_owned(),
                ));
            }
            let parent = parent_i as usize;
            let ch = (cur as i32) ^ nodes[parent].0;
            if !(0..128).contains(&ch) {
                return Err(PolarError::InvalidInput(
                    "ARH1: invalid path character".to_owned(),
                ));
            }
            prefix.push(ch as u8);
            cur = parent;
        }
        prefix.reverse();
        prefix.extend_from_slice(&strings[off..end]);
        names.insert(fid, String::from_utf8_lossy(&prefix).into_owned());
    }
    let mut out = Vec::new();
    for i in 0..fn_cnt {
        let base = fo + i * 24;
        let off = le_u64(d, base).unwrap_or(0);
        let size = le_u32(d, base + 8).unwrap_or(0) as usize;
        let flags = le_u32(d, base + 16).unwrap_or(0);
        let fid = le_u32(d, base + 20).unwrap_or(0);
        if size > 0 {
            let nm = names
                .get(&fid)
                .cloned()
                .unwrap_or_else(|| format!("#{fid}"));
            let stored = size + if (flags & 2) != 0 { 48 } else { 0 };
            out.push((nm, off, stored));
        }
    }
    Ok(out)
}

pub fn xbc_data(d: &[u8], off: usize) -> Result<Option<(Vec<u8>, usize)>> {
    if off + 48 > d.len() || &d[off..off + 4] != b"xbc1" {
        return Ok(None);
    }
    let kind = le_u32(d, off + 4).unwrap_or(u32::MAX);
    let raw = le_u32(d, off + 8).unwrap_or(0) as usize;
    let size = le_u32(d, off + 12).unwrap_or(0) as usize;
    if !matches!(kind, 0 | 1 | 3) || size == 0 || off + 48 + size > d.len() {
        return Ok(None);
    }
    let slice = &d[off + 48..off + 48 + size];
    let data = match kind {
        0 => slice.to_vec(),
        1 => zlib_decompress(slice, &format!("XBC1 @{off:#x}"))?,
        3 => zstd_decompress(slice, &format!("XBC1 @{off:#x}"))?,
        _ => return Ok(None),
    };
    if data.len() != raw {
        return Err(PolarError::InvalidInput(format!(
            "XBC1 @{off:#x}: expected {raw} bytes, decoded {}",
            data.len()
        )));
    }
    Ok(Some((data, off + 48 + size)))
}

pub fn monolith_cmp_data(d: &[u8], off: usize) -> Result<Option<(Vec<u8>, usize)>> {
    if off + 16 > d.len() || &d[off..off + 8] != b"cmp\0zlib" {
        return Ok(None);
    }
    let size = le_u32(d, off + 8).unwrap_or(0) as usize;
    let raw = le_u32(d, off + 12).unwrap_or(0) as usize;
    if size == 0 || size > d.len() - off - 16 {
        return Ok(None);
    }
    let Some((data, consumed)) = zlib_decompress_one(&d[off + 16..off + 16 + size], raw) else {
        return Err(PolarError::InvalidInput(format!(
            "cmp zlib @{off:#x}: damaged payload"
        )));
    };
    if consumed != size || data.len() != raw {
        return Err(PolarError::InvalidInput(format!(
            "cmp zlib @{off:#x}: payload does not match stored/raw sizes"
        )));
    }
    Ok(Some((data, off + 16 + size)))
}

pub fn hcps_shaders(d: &[u8], base: usize, label: &str) -> Result<Vec<ShaderItem>> {
    let sub = |off: usize, n: usize| -> Result<&[u8]> {
        if off < base || off.checked_add(n).is_none_or(|e| e > d.len()) {
            return Err(PolarError::InvalidInput(format!(
                "{label} HCPS @{base:#x}: section out of bounds"
            )));
        }
        Ok(&d[off..off + n])
    };
    sub(base, 72)?;
    let table = le_u32(d, base + 8).unwrap_or(0) as usize;
    let count = le_u32(d, base + 12).unwrap_or(0) as usize;
    let slct_off = le_u32(d, base + 24).unwrap_or(0) as usize;
    let slct_size = le_u32(d, base + 28).unwrap_or(0) as usize;
    let code_off = le_u32(d, base + 32).unwrap_or(0) as usize;
    let code_size = le_u32(d, base + 36).unwrap_or(0) as usize;
    let ctl_off = le_u32(d, base + 40).unwrap_or(0) as usize;
    let ctl_size = le_u32(d, base + 44).unwrap_or(0) as usize;
    sub(base + table, count * 8)?;
    let slcts = sub(base + slct_off, slct_size)?;
    let codes = sub(base + code_off, code_size)?;
    let ctls = sub(base + ctl_off, ctl_size)?;
    if code_size == 0 && ctl_size == 0 {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for i in 0..count {
        let s = le_u32(d, base + table + 8 * i).unwrap_or(0) as usize;
        if s + 72 > slcts.len() || &slcts[s..s + 4] != b"SLCT" {
            return Err(PolarError::InvalidInput(format!(
                "{label} HCPS: invalid SLCT {i}"
            )));
        }
        let num = le_u32(slcts, s + 16).unwrap_or(0) as usize;
        let ptr = le_u32(slcts, s + 20).unwrap_or(0) as usize;
        let mut c = le_u32(slcts, s + 40).unwrap_or(0) as usize;
        let cn = le_u32(slcts, s + 44).unwrap_or(0) as usize;
        let mut k = le_u32(slcts, s + 48).unwrap_or(0) as usize;
        let kn = le_u32(slcts, s + 52).unwrap_or(0) as usize;
        let ce = c.saturating_add(cn);
        let ke = k.saturating_add(kn);
        if s + ptr + num * 8 > slcts.len() || ce > ctls.len() || ke > codes.len() {
            return Err(PolarError::InvalidInput(format!(
                "{label} HCPS SLCT {i}: variant range out of bounds"
            )));
        }
        for j in 0..num {
            let po = le_u32(slcts, s + ptr + j * 8).unwrap_or(0) as usize;
            let pn = le_u32(slcts, s + ptr + j * 8 + 4).unwrap_or(0) as usize;
            let p = s + po;
            if pn < 32 || p + pn > slcts.len() {
                return Err(PolarError::InvalidInput(format!(
                    "{label} HCPS: invalid NVSD"
                )));
            }
            let vo = le_u32(slcts, p + 24).unwrap_or(0) as usize;
            let vn = le_u32(slcts, p + 28).unwrap_or(0) as usize;
            if vn == 0 || vo + vn * 20 > pn {
                return Err(PolarError::InvalidInput(format!(
                    "{label} HCPS: invalid NVSD stage records"
                )));
            }
            let rec_at = p + vo + (vn - 1) * 20;
            let vs = le_u32(slcts, rec_at + 4).unwrap_or(0) as usize;
            let ps = le_u32(slcts, rec_at + 8).unwrap_or(0) as usize;
            let vc = le_u32(slcts, rec_at + 12).unwrap_or(0) as usize;
            let pc = le_u32(slcts, rec_at + 16).unwrap_or(0) as usize;
            let pend = c.saturating_add(vc).saturating_add(pc);
            let kend = k.saturating_add(vs).saturating_add(ps);
            if pend > ce || kend > ke {
                return Err(PolarError::InvalidInput(format!(
                    "{label} HCPS: program exceeds SLCT range"
                )));
            }
            while c < pend {
                if c + NVN2_KEY_CTL > pend {
                    return Err(PolarError::InvalidInput(format!(
                        "{label} HCPS: truncated control"
                    )));
                }
                let nvn2 = nvn2_ctl(&ctls[c..c + NVN2_KEY_CTL]);
                if !nvn2 && c + 0x708 > pend {
                    return Err(PolarError::InvalidInput(format!(
                        "{label} HCPS: truncated control"
                    )));
                }
                let nc = le_u32(ctls, c + if nvn2 { 0x30 } else { 0x20 }).unwrap_or(0) as usize;
                let nk = le_u32(ctls, c + if nvn2 { 0x44 } else { 0x704 }).unwrap_or(0) as usize;
                if nc < (if nvn2 { NVN2_KEY_CTL } else { 0x760 })
                    || c + nc > pend
                    || nk == 0
                    || k + nk > kend
                {
                    return Err(PolarError::InvalidInput(format!(
                        "{label} HCPS: shader exceeds program range"
                    )));
                }
                let ctl = &ctls[c..c + nc];
                let code = &codes[k..k + nk];
                c += (nc + 7) & !7;
                k += nk;
                let st = if nvn2 {
                    nvn2_stage(ctl, code)
                } else {
                    glslc_stage(ctl, code)
                }
                .ok_or_else(|| {
                    PolarError::InvalidInput(format!(
                        "{label} HCPS SLCT {i} variant {j}: unknown stage"
                    ))
                })?;
                if let Some(why) = check(st, ctl, code) {
                    return Err(PolarError::InvalidInput(format!(
                        "{label} HCPS SLCT {i} variant {j}: {why}"
                    )));
                }
                out.push(ShaderItem {
                    where_label: format!("{label}#HCPS@{base:#x}#var{i}.{j}"),
                    stage: st,
                    ctl: ctl.to_vec(),
                    code: code.to_vec(),
                });
            }
            if k != kend {
                return Err(PolarError::InvalidInput(format!(
                    "{label} HCPS: unused program code bytes"
                )));
            }
        }
        if c != ce || k != ke {
            return Err(PolarError::InvalidInput(format!(
                "{label} HCPS SLCT {i}: unused control/code bytes"
            )));
        }
    }
    Ok(out)
}

pub fn slct_shaders(d: &[u8], base: usize, label: &str) -> Result<Vec<ShaderItem>> {
    if base + 72 > d.len() {
        return Ok(Vec::new());
    }
    let c = le_u32(d, base + 40).unwrap_or(0) as usize;
    let cn = le_u32(d, base + 44).unwrap_or(0) as usize;
    let k = le_u32(d, base + 48).unwrap_or(0) as usize;
    let kn = le_u32(d, base + 52).unwrap_or(0) as usize;
    let size = c.saturating_add(cn).max(k.saturating_add(kn));
    if c.min(k) < 72 || size > d.len() - base {
        return Ok(Vec::new());
    }
    let mut wrapped = Vec::with_capacity(80 + size);
    let mut hdr = [0u8; 80];
    hdr[..4].copy_from_slice(b"HCPS");
    hdr[8..12].copy_from_slice(&72u32.to_le_bytes());
    hdr[12..16].copy_from_slice(&1u32.to_le_bytes());
    for (idx, val) in [80u32, size as u32, 80, size as u32, 80, size as u32]
        .into_iter()
        .enumerate()
    {
        hdr[24 + 4 * idx..28 + 4 * idx].copy_from_slice(&val.to_le_bytes());
    }
    wrapped.extend_from_slice(&hdr);
    wrapped.extend_from_slice(&d[base..base + size]);
    hcps_shaders(&wrapped, 0, &format!("{label}#SLCT@{base:#x}"))
}

pub fn monolith_shaders(d: &[u8], label: &str, out: &mut Shaders) -> Result<()> {
    let mut markers: Vec<(usize, bool, usize)> = memmem::find_iter(d, b"xbc1")
        .map(|o| (o, true, 4))
        .chain(memmem::find_iter(d, b"cmp\0zlib").map(|o| (o, false, 8)))
        .collect();
    markers.sort_unstable();

    let mut pos = 0usize;
    let mut compressed: Vec<(usize, usize)> = Vec::new();
    for (off, is_xbc, mlen) in markers {
        if off < pos {
            continue;
        }
        let res = if is_xbc {
            xbc_data(d, off)?
        } else {
            monolith_cmp_data(d, off)?
        };
        if let Some((dec, end)) = res {
            pos = end;
            compressed.push((off, end));
            let tag = if is_xbc { "XBC1" } else { "cmp-zlib" };
            monolith_shaders(&dec, &format!("{label}#{tag}@{off:#x}"), out)?;
        } else {
            pos = off + mlen;
        }
    }

    let mut ci = 0usize;
    for base in memmem::find_iter(d, b"HCPS") {
        while ci < compressed.len() && compressed[ci].1 <= base {
            ci += 1;
        }
        if ci < compressed.len() && compressed[ci].0 <= base {
            continue;
        }
        if base + 8 <= d.len() && matches!(le_u32(d, base + 4), Some(1000 | 1010)) {
            out.extend_items(hcps_shaders(d, base, label)?)?;
        }
    }
    out.extend_items(glslc_shaders(d, label, false, &compressed, None, None)?)?;
    Ok(())
}

pub fn arh_shaders(
    ctx: &ScanContext,
    reader: &dyn ReadAt,
    rel: &str,
    entries: &[(String, u64, usize)],
    out: &mut Shaders,
) -> Result<()> {
    for (name, off, size) in entries {
        ctx.cancel.check()?;
        let data = reader.read_range(*off, *size)?;
        monolith_shaders(&data, &format!("/{rel}{name}"), out)?;
    }
    Ok(())
}

// ============================================================================
// Criterion BND2, Heaps PAK, Alchemy IGA
// ============================================================================

pub const BND2: &[u8; 4] = b"bnd2";
pub const HEAPS_CACHE: &str = "shaders.cache.nx";
pub const IGA: &[u8; 4] = b"IGA\x1a";
pub const IGA_BLOCK: usize = 0x8000;

pub type Bnd2Resource = (u64, u32, usize, Vec<u8>);

pub fn bnd2_resources(d: &[u8], label: &str) -> Result<Vec<Bnd2Resource>> {
    span(d, 4, 40, &format!("{label}: bnd2 header"))?;
    let ver = le_u32(d, 4).unwrap_or(0);
    let cnt = le_u32(d, 16).unwrap_or(0) as usize;
    let eoff = le_u32(d, 20).unwrap_or(0) as usize;
    let datoff = [
        le_u32(d, 24).unwrap_or(0) as usize,
        le_u32(d, 28).unwrap_or(0) as usize,
        le_u32(d, 32).unwrap_or(0) as usize,
        le_u32(d, 36).unwrap_or(0) as usize,
    ];
    let flags = le_u32(d, 40).unwrap_or(0);
    let table_end = eoff.saturating_add(cnt.saturating_mul(0x50));
    if (ver != 2 && ver != 3) || eoff < 0x30 || table_end > d.len() {
        return Err(PolarError::InvalidInput(format!(
            "{label}: bnd2 version {ver} with {cnt} entries at {eoff:#x} is not a layout this reader knows"
        )));
    }
    let mut out = Vec::new();
    for i in 0..cnt {
        let e = eoff + i * 0x50;
        let rid = le_u64(d, e).unwrap_or(0);
        let typ = le_u32(d, e + 0x44).unwrap_or(0);
        for (k, &base_off) in datoff.iter().enumerate() {
            let expected = (le_u32(d, e + 0x10 + 4 * k).unwrap_or(0) & 0x0fff_ffff) as usize;
            let n = (le_u32(d, e + 0x20 + 4 * k).unwrap_or(0) & 0x0fff_ffff) as usize;
            let off = le_u32(d, e + 0x30 + 4 * k).unwrap_or(0) as usize;
            let where_s = format!("{label}: bnd2 resource {rid:016x} block {k}");
            if n == 0 {
                if expected != 0 {
                    return Err(PolarError::InvalidInput(format!(
                        "{where_s}: declares {expected} bytes and has none stored"
                    )));
                }
                continue;
            }
            let start = base_off.saturating_add(off);
            if start < table_end {
                return Err(PolarError::InvalidInput(format!(
                    "{where_s}: its data at {start:#x} starts inside the resource table"
                )));
            }
            let raw = span(d, start, n, &where_s)?;
            let data = if (flags & 1) != 0 {
                let Some((dec, _)) = zlib_decompress_one(raw, expected) else {
                    return Err(PolarError::InvalidInput(format!(
                        "{where_s}: incomplete zlib stream or decompressed size differs from declared size {expected}"
                    )));
                };
                if dec.len() != expected {
                    return Err(PolarError::InvalidInput(format!(
                        "{where_s}: incomplete zlib stream or decompressed size differs from declared size {expected}"
                    )));
                }
                dec
            } else {
                if raw.len() != expected {
                    return Err(PolarError::InvalidInput(format!(
                        "{where_s}: stored size differs from declared size {expected}"
                    )));
                }
                raw.to_vec()
            };
            out.push((rid, typ, k, data));
        }
    }
    Ok(out)
}

pub fn bnd2_shaders(d: &[u8], label: &str) -> Result<Vec<ShaderItem>> {
    let mut found = Vec::new();
    for (rid, typ, k, r) in bnd2_resources(d, label)? {
        if memmem::find(&r, &GLSLC_MAGIC).is_some() {
            found.extend(glslc_shaders(
                &r,
                &format!("{label}/{rid:016x}.{typ:x}.{k}"),
                false,
                &[],
                None,
                None,
            )?);
        }
    }
    Ok(found)
}

pub fn heaps_pak_files(reader: &dyn ReadAt) -> Result<Option<Vec<(String, u64, usize)>>> {
    if reader.len() < 12 {
        return Ok(None);
    }
    let head = reader.read_range(0, 12)?;
    if &head[..3] != b"PAK" || head[3] > 1 {
        return Ok(None);
    }
    let size = le_i32(&head, 4).unwrap_or(0);
    let dsize = le_i32(&head, 8).unwrap_or(-1);
    if size <= 12 || size > (1 << 28) || dsize < 0 {
        return Ok(None);
    }
    let size = size as usize;
    let h = reader.read_range(12, size - 12)?;
    let mut out = Vec::new();
    fn parse_entry(
        h: &[u8],
        mut p: usize,
        path: &str,
        hdr_size: u64,
        out: &mut Vec<(String, u64, usize)>,
        depth: usize,
    ) -> Option<usize> {
        if depth > 64 {
            return None;
        }
        let n = usize::from(*h.get(p)?);
        let name = std::str::from_utf8(h.get(p + 1..p + 1 + n)?).ok()?;
        let fl = *h.get(p + 1 + n)?;
        p += n + 2;
        let full = if name.is_empty() {
            path.to_owned()
        } else {
            format!("{path}/{name}")
        };
        if (fl & 1) != 0 {
            let cnt = le_i32(h, p)?;
            p += 4;
            if cnt < 0 {
                return None;
            }
            for _ in 0..cnt {
                p = parse_entry(h, p, &full, hdr_size, out, depth + 1)?;
            }
            Some(p)
        } else {
            let pos = if (fl & 2) != 0 {
                let bits = le_u64(h, p)?;
                p += 8;
                f64::from_bits(bits) as i64
            } else {
                let v = i64::from(le_i32(h, p)?);
                p += 4;
                v
            };
            let n_sz = le_i32(h, p)?;
            p += 8;
            if pos < 0 || n_sz < 0 {
                return None;
            }
            out.push((full, hdr_size + pos as u64, n_sz as usize));
            Some(p)
        }
    }
    let start = if head[3] != 0 { 64 } else { 0 };
    let Some(end) = parse_entry(&h, start, "", size as u64, &mut out, 0) else {
        return Ok(None);
    };
    if h.get(end..end + 4) == Some(b"DATA") {
        Ok(Some(out))
    } else {
        Ok(None)
    }
}

pub fn heaps_shaders(d: &[u8], label: &str) -> Result<Vec<ShaderItem>> {
    let mut found = Vec::new();
    let engine = base64::engine::general_purpose::STANDARD;
    for pos in memmem::find_iter(d, b"//BIN=") {
        let start = pos + 6;
        let Some(rel_end) = memchr::memchr(b'#', &d[start..]) else {
            continue;
        };
        let b64 = &d[start..start + rel_end];
        if b64.is_empty()
            || !b64
                .iter()
                .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'='))
        {
            continue;
        }
        let Ok(raw) = engine.decode(b64) else {
            continue;
        };
        found.extend(glslc_shaders(
            &raw,
            &format!("{label}@{pos:#x}"),
            false,
            &[],
            None,
            None,
        )?);
    }
    if found.is_empty() {
        return Err(PolarError::InvalidInput(format!(
            "{label}: no GLSLC output in //BIN= comments"
        )));
    }
    Ok(found)
}

#[derive(Debug, Clone)]
pub struct IgaEntry {
    pub name: String,
    pub offset: u64,
    pub length: usize,
    pub blocks: Option<Vec<(u32, bool)>>,
}

pub fn iga_entries(reader: &dyn ReadAt) -> Result<Option<(usize, Vec<IgaEntry>)>> {
    if reader.len() < 0x38 {
        return Ok(None);
    }
    let h = reader.read_range(0, 0x38)?;
    if &h[..4] != IGA {
        return Ok(None);
    }
    let ver = le_u32(&h, 4).unwrap_or(0);
    let nf = le_u32(&h, 12).unwrap_or(0) as usize;
    let sector = le_u32(&h, 16).unwrap_or(0) as usize;
    let nl = le_u32(&h, 28).unwrap_or(0) as usize;
    let nm = le_u32(&h, 32).unwrap_or(0) as usize;
    let ns = le_u32(&h, 36).unwrap_or(0) as usize;
    let noff = le_u64(&h, 0x28).unwrap_or(0);
    let nsz = le_u32(&h, 0x30).unwrap_or(0) as usize;
    if ver != 13 {
        return Err(PolarError::InvalidInput(format!(
            "igArchive version {ver}: only 13 is known"
        )));
    }
    if sector == 0 || nf > (1 << 24) || nl.max(nm).max(ns) > (1 << 26) || nsz > (1 << 28) {
        return Err(PolarError::InvalidInput(
            "igArchive: a header count out of range".to_owned(),
        ));
    }
    let base = 0x38 + 4 * nf;
    let tl = base + 16 * nf;
    let tm = tl + 4 * nl;
    let ts = tm + 2 * nm;
    let t = reader.read_range(0, ts + ns)?;
    let names = reader.read_range(noff, nsz)?;
    if names.len() < 4 * nf {
        return Err(PolarError::InvalidInput(
            "igArchive: its tables end past the file".to_owned(),
        ));
    }
    let mut out = Vec::with_capacity(nf);
    for i in 0..nf {
        let off = le_u32(&t, base + 16 * i).unwrap_or(0) as u64;
        let length = le_u32(&t, base + 16 * i + 8).unwrap_or(0) as usize;
        let mode = le_u32(&t, base + 16 * i + 12).unwrap_or(0);
        let a0 = le_u32(&names, 4 * i).unwrap_or(0) as usize;
        let Some(first_nul) = names.get(a0..).and_then(|s| memchr::memchr(0, s)) else {
            return Err(PolarError::InvalidInput(format!(
                "igArchive: file {i} has no name"
            )));
        };
        let a = a0 + first_nul + 1;
        let Some(second_nul) = names.get(a..).and_then(|s| memchr::memchr(0, s)) else {
            return Err(PolarError::InvalidInput(format!(
                "igArchive: file {i} has no name"
            )));
        };
        let name = String::from_utf8_lossy(&names[a..a + second_nul]).into_owned();
        if mode == 0xffff_ffff {
            out.push(IgaEntry {
                name,
                offset: off,
                length,
                blocks: None,
            });
            continue;
        }
        if (mode >> 28) != 2 {
            return Err(PolarError::InvalidInput(format!(
                "igArchive: {name}: compression {} is not known (2, LZMA, is)",
                mode >> 28
            )));
        }
        let n = length.div_ceil(IGA_BLOCK);
        let (at, w, cnt) = if length <= 0x7f * sector {
            (ts, 1usize, ns)
        } else if length <= 0x7fff * sector {
            (tm, 2usize, nm)
        } else {
            (tl, 4usize, nl)
        };
        let first = (mode & 0x0fff_ffff) as usize;
        if first + n > cnt {
            return Err(PolarError::InvalidInput(format!(
                "igArchive: {name}: its blocks end past the block table"
            )));
        }
        let top = 1u32 << (8 * w - 1);
        let mut blks = Vec::with_capacity(n);
        for k in 0..n {
            let v = match w {
                1 => u32::from(t[at + first + k]),
                2 => u32::from(le_u16(&t, at + 2 * (first + k)).unwrap_or(0)),
                _ => le_u32(&t, at + 4 * (first + k)).unwrap_or(0),
            };
            blks.push((v & (top - 1), (v & top) != 0));
        }
        out.push(IgaEntry {
            name,
            offset: off,
            length,
            blocks: Some(blks),
        });
    }
    Ok(Some((sector, out)))
}

pub fn iga_member(reader: &dyn ReadAt, sector: usize, ent: &IgaEntry) -> Result<Vec<u8>> {
    let Some(ref blocks) = ent.blocks else {
        return reader.read_range(ent.offset, ent.length);
    };
    let mut out = Vec::with_capacity(ent.length);
    for &(sec, packed) in blocks {
        let want = IGA_BLOCK.min(ent.length.saturating_sub(out.len()));
        let pos = ent.offset + (sec as u64) * (sector as u64);
        if !packed {
            out.extend_from_slice(&reader.read_range(pos, want)?);
            continue;
        }
        let h = reader.read_range(pos, 9)?;
        let n = le_u32(&h, 0).unwrap_or(0) as usize;
        let pr = h[4];
        if pr >= 9 * 5 * 5 {
            return Err(PolarError::InvalidInput(
                "igArchive: a block with LZMA properties out of range".to_owned(),
            ));
        }
        let dict_sz = le_u32(&h, 5).unwrap_or(4096).max(4096);
        let raw = reader.read_range(pos + 9, n)?;
        let mut framed = Vec::with_capacity(13 + raw.len());
        framed.push(pr);
        framed.extend_from_slice(&dict_sz.to_le_bytes());
        framed.extend_from_slice(&(want as u64).to_le_bytes());
        framed.extend_from_slice(&raw);
        let mut dec = Vec::with_capacity(want);
        lzma_rs::lzma_decompress(&mut Cursor::new(&framed), &mut dec).map_err(|e| {
            PolarError::InvalidInput(format!("igArchive: a block does not decode ({e})"))
        })?;
        if dec.len() != want {
            return Err(PolarError::InvalidInput(format!(
                "igArchive: a block decodes to {} bytes, not {want}",
                dec.len()
            )));
        }
        out.extend_from_slice(&dec);
    }
    if out.len() != ent.length {
        return Err(PolarError::InvalidInput(format!(
            "igArchive: {} bytes read of a file of {}",
            out.len(),
            ent.length
        )));
    }
    Ok(out)
}

pub fn iga_shaders(
    ctx: &ScanContext,
    reader: &dyn ReadAt,
    rel: &str,
    out: &mut Shaders,
) -> Result<()> {
    let Some((sector, ents)) = iga_entries(reader)? else {
        return Ok(());
    };
    for ent in &ents {
        ctx.cancel.check()?;
        let d = iga_member(reader, sector, ent)?;
        if memmem::find(&d, &GLSLC_MAGIC).is_some() {
            out.extend_items(glslc_shaders(
                &d,
                &format!("/{rel}/{}", ent.name),
                false,
                &[],
                None,
                None,
            )?)?;
        }
    }
    Ok(())
}

// ============================================================================
// REDengine 3 (RDHS / FZLC: The Witcher 3)
// ============================================================================

pub const RDHS: &[u8; 4] = b"RDHS";
pub const FZLC: &[u8; 4] = b"FZLC";

pub fn rdhs_shaders(reader: &dyn ReadAt, label: &str) -> Result<Vec<ShaderItem>> {
    let size = reader.len();
    if size < 16 {
        return Err(PolarError::InvalidInput(format!(
            "{label}: truncated RDHS shader cache"
        )));
    }
    let foot = reader.read_range(size - 16, 16)?;
    let idx = le_u64(&foot, 0).unwrap_or(u64::MAX);
    let magic = &foot[8..12];
    let ver = le_u32(&foot, 12).unwrap_or(0);
    if magic != RDHS || ver != 3 || idx > size - 16 {
        return Err(PolarError::InvalidInput(format!(
            "{label}: footer {magic:?} version {ver}, index {idx:#x}: not a version 3 RDHS shader cache"
        )));
    }
    let d = reader.read_range(0, idx as usize)?;
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut n = 0usize;
    while pos < d.len() {
        let where_s = format!("{label}: record {n} at {pos:#x}");
        if pos + 17 > d.len() {
            return Err(PolarError::InvalidInput(format!(
                "{where_s}: header runs past the index at {idx:#x}"
            )));
        }
        let flag = d[pos + 8];
        let raw = le_u32(&d, pos + 9).unwrap_or(0) as usize;
        let stored = le_u32(&d, pos + 13).unwrap_or(0) as usize;
        let start = pos + 17;
        let end = start.saturating_add(stored);
        if flag != 1 || stored < 4 || end > d.len() || d[start..start + 4] != ZSTD_MAGIC {
            return Err(PolarError::InvalidInput(format!(
                "{where_s}: flag {flag}, stored {stored}, not a zstd frame inside the records"
            )));
        }
        let blob = zstd_decompress(&d[start..end], &where_s)?;
        if blob.len() != raw {
            return Err(PolarError::InvalidInput(format!(
                "{where_s} decompresses to {} bytes, its header says {raw}",
                blob.len()
            )));
        }
        let got = glslc_shaders(&blob, &format!("{label}@{pos:#x}"), false, &[], None, None)?;
        if got.is_empty() {
            return Err(PolarError::InvalidInput(format!(
                "{where_s} holds no whole GLSLC output"
            )));
        }
        out.extend(got);
        pos = end;
        n += 1;
    }
    Ok(out)
}

pub fn fzlc_shaders(reader: &dyn ReadAt, label: &str) -> Result<Vec<ShaderItem>> {
    let d = reader.read_all()?;
    let count = field_u32(&d, 4, label)? as usize;
    let mut at = field_u32(&d, 8, label)? as usize;
    if 12 + 12 * count > at || at > d.len() {
        return Err(PolarError::InvalidInput(format!(
            "{label}: {count} chunks with data at {at:#x} in {} bytes",
            d.len()
        )));
    }
    let mut joined = Vec::new();
    for i in 0..count {
        let base = 12 + 12 * i;
        let stored = le_u32(&d, base).unwrap_or(0) as usize;
        let raw = le_u32(&d, base + 4).unwrap_or(0) as usize;
        let nxt = le_u32(&d, base + 8).unwrap_or(0) as usize;
        let where_s = format!("{label}: chunk {i} at {at:#x}");
        if stored == 0 {
            if raw != 0 {
                return Err(PolarError::InvalidInput(format!(
                    "{where_s}: {raw} decoded bytes but no stored data"
                )));
            }
            continue;
        }
        let end = at.saturating_add(stored);
        if end > d.len() || (i + 1 < count && nxt != end) {
            return Err(PolarError::InvalidInput(format!(
                "{where_s}: stored {stored}, next {nxt:#x}: inconsistent"
            )));
        }
        let slice = &d[at..end];
        if stored != raw {
            if !slice.starts_with(&ZSTD_MAGIC) {
                return Err(PolarError::InvalidInput(format!(
                    "{where_s}: compressed data has no zstd frame header"
                )));
            }
            let p = zstd_decompress(slice, &where_s)?;
            if p.len() != raw {
                return Err(PolarError::InvalidInput(format!(
                    "{where_s} decompresses to {} bytes, its entry says {raw}",
                    p.len()
                )));
            }
            joined.extend_from_slice(&p);
        } else {
            joined.extend_from_slice(slice);
        }
        at = end;
    }
    glslc_shaders(&joined, label, false, &[], None, None)
}

// ============================================================================
// CryEngine (CPCK / Okumura LZSS) & phx (PDAT / PMAP)
// ============================================================================

pub const CPCK: &[u8; 4] = b"CPCK";
pub const PDAT: &[u8; 4] = b"PDAT";
pub const PDAT_PMAP: &[u8; 4] = b"PMAP";
const PDAT_CTL: [u8; 8] = [0x34, 0x12, 0x76, 0x98, 0xc9, 0x00, 0x00, 0x00];
const PDAT_SPAN: usize = 1 << 20;
const PDAT_HEAD: usize = 0x21000;

pub fn cry_lzss(src: &[u8], n: usize, label: &str) -> Result<Vec<u8>> {
    let mut ring = [b' '; 4096];
    let mut r = 4078usize;
    let mut out = Vec::with_capacity(n);
    let mut i = 0usize;
    let mut flags = 0u32;
    while out.len() < n && i < src.len() {
        flags >>= 1;
        if (flags & 0x100) == 0 {
            flags = u32::from(src[i]) | 0xff00;
            i += 1;
        }
        if (flags & 1) != 0 {
            if i >= src.len() {
                break;
            }
            let b = src[i];
            out.push(b);
            ring[r] = b;
            r = (r + 1) & 4095;
            i += 1;
        } else {
            if i + 1 >= src.len() {
                break;
            }
            let pos = usize::from(src[i]) | (usize::from(src[i + 1] & 0xf0) << 4);
            let ln = usize::from(src[i + 1] & 0x0f) + 3;
            i += 2;
            for k in 0..ln {
                let c = ring[(pos + k) & 4095];
                out.push(c);
                ring[r] = c;
                r = (r + 1) & 4095;
            }
        }
    }
    if out.len() != n {
        return Err(PolarError::InvalidInput(format!(
            "{label}: LZSS gives {} of {n} bytes",
            out.len()
        )));
    }
    Ok(out)
}

pub fn cpck_shaders(d: &[u8], label: &str) -> Result<Vec<ShaderItem>> {
    let mut out = Vec::new();
    if d.len() < 16 {
        return Ok(out);
    }
    let ver = le_u32(d, 4).unwrap_or(0);
    let n = le_u32(d, 8).unwrap_or(0) as usize;
    let diroff = le_u32(d, 12).unwrap_or(0) as usize;
    if ver != 10 || diroff < 16 || diroff.checked_add(12 * n) != Some(d.len()) {
        return Ok(out);
    }
    for k in 0..n {
        let base = diroff + 12 * k;
        let h = field_u32(d, base, label)?;
        let raw_size = field_u32(d, base + 4, label)?;
        let off = field_u32(d, base + 8, label)? as usize;
        let size = (raw_size & 0x00ff_ffff) as usize;
        let packed = (raw_size >> 31) != 0;
        if off < 16 || off.checked_add(size).is_none_or(|e| e > diroff) {
            return Err(PolarError::InvalidInput(format!(
                "{label}: CPCK entry {h:#010x} lies outside the data area"
            )));
        }
        if packed && size < 4 {
            return Err(PolarError::InvalidInput(format!(
                "{label}: compressed CPCK entry {h:#010x} is shorter than its 4-byte decoded size"
            )));
        }
        let owned;
        let e: &[u8] = if packed {
            let dec_sz = field_u32(d, off, label)? as usize;
            owned = cry_lzss(&d[off + 4..off + size], dec_sz, &format!("{label}#{h:08x}"))?;
            &owned
        } else {
            &d[off..off + size]
        };
        for c in memmem::find_iter(e, &CTL_MAGIC) {
            if c + 0x708 > e.len() {
                continue;
            }
            let nctl = le_u32(e, c + 0x20).unwrap_or(0) as usize;
            let ncode = le_u32(e, c + 0x704).unwrap_or(0) as usize;
            if ncode == 0 || ncode > c || c + nctl > e.len() {
                continue;
            }
            let ctl = &e[c..c + nctl];
            let code = &e[c - ncode..c];
            if let Some(st) = glslc_stage(ctl, code) {
                if check(st, ctl, code).is_none() {
                    out.push(ShaderItem {
                        where_label: format!("{label}#CPCK{h:08x}"),
                        stage: st,
                        ctl: ctl.to_vec(),
                        code: code.to_vec(),
                    });
                }
            }
        }
    }
    Ok(out)
}

pub fn pdat_shaders(
    ctx: &ScanContext,
    reader: &dyn ReadAt,
    rel: &str,
    start: u64,
    end: u64,
    out: &mut Shaders,
) -> Result<()> {
    let span_len = ((end - start) as usize).saturating_add(PDAT_SPAN);
    let read_len = span_len.min((reader.len().saturating_sub(start)) as usize);
    let d = reader.read_range(start, read_len)?;
    let scan_end = (end - start) as usize;

    let parse_program = |x: &[u8], at: u64, label: &str, out: &mut Shaders| -> Result<()> {
        for c in memmem::find_iter(x, &PDAT_CTL) {
            if (c & 7) != 0 || c + NVN2_KEY_CTL > x.len() {
                continue;
            }
            let nctl = le_u32(x, c + 0x30).unwrap_or(0) as usize;
            let ncode = le_u32(x, c + 0x44).unwrap_or(0) as usize;
            if nctl < NVN2_KEY_CTL || c + nctl + ncode > x.len() {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: the control section at {c:#x} runs past its record"
                )));
            }
            let ctl = &x[c..c + nctl];
            let code = &x[c + nctl..c + nctl + ncode];
            let st = nvn2_stage(ctl, code).ok_or_else(|| {
                PolarError::InvalidInput(format!(
                    "{label}: the shader at {c:#x} is not one: no stage"
                ))
            })?;
            if let Some(why) = check(st, ctl, code) {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: the shader at {c:#x} is not one: {why}"
                )));
            }
            out.push(
                format!("{label}@{at:#x}#var0"),
                st,
                ctl.to_vec(),
                code.to_vec(),
            )?;
        }
        Ok(())
    };

    let mut frames: Vec<(usize, usize)> = Vec::new();
    let mut scan_from = 0usize;
    while scan_from < scan_end {
        ctx.cancel.check()?;
        let Some(rel_p) = memmem::find(&d[scan_from..scan_end], &ZSTD_MAGIC) else {
            break;
        };
        let p = scan_from + rel_p;
        scan_from = p + 4;
        let head = zstd_peek(&d[p..d.len().min(p + PDAT_HEAD)], 8).unwrap_or_default();
        if head.get(4..8) == Some(PDAT_PMAP) {
            let (x, consumed) = zstd_decode_single_frame(
                &d[p..d.len().min(p + PDAT_SPAN)],
                PDAT_SPAN,
                &format!("/{rel}: the PMAP frame at {:#x}", start + p as u64),
            )?;
            frames.push((p, p + consumed));
            parse_program(&x, start + p as u64, &format!("/{rel}#PMAP"), out)?;
        }
    }

    for c in memmem::find_iter(&d[..scan_end.min(d.len())], &PDAT_CTL) {
        if frames.iter().any(|&(a, b)| a <= c && c < b) {
            continue;
        }
        if c + 0x48 > d.len() {
            continue;
        }
        let n =
            le_u32(&d, c + 0x30).unwrap_or(0) as usize + le_u32(&d, c + 0x44).unwrap_or(0) as usize;
        if c + n <= d.len() {
            parse_program(&d[c..c + n], start + c as u64, &format!("/{rel}#PMAP"), out)?;
        }
    }
    Ok(())
}

// ============================================================================
// VFS2 / Early VFS3
// ============================================================================

pub const VFS2: &[u8; 4] = b"VFS2";
const VFS2_MAX: usize = 16 << 20;

pub fn zstd_block(data: &[u8], size: usize, label: &str) -> Result<Vec<u8>> {
    zstd_decompress_exact(data, size, label)
}

pub fn vfs2_shaders(d: &[u8], label: &str) -> Result<Vec<ShaderItem>> {
    let v3 = d.get(..4) == Some(b"VFS3");
    let start = if v3 { 8usize } else { 4usize };
    if d.len() < start + 12 || (!v3 && d.get(..4) != Some(VFS2)) {
        return Err(PolarError::InvalidInput(format!(
            "{label}: truncated VFS2 header ({} bytes)",
            d.len()
        )));
    }
    let align = if v3 {
        field_u32(d, 4, label)? as usize
    } else {
        1
    };
    if !matches!(align, 1 | 16 | 32) {
        return Err(PolarError::InvalidInput(format!(
            "{label}: invalid VFS alignment {align}"
        )));
    }
    let ndir = field_u32(d, start, &format!("{label} VFS2 header"))? as usize;
    if ndir > (d.len() - start - 12) / 20 {
        return Err(PolarError::InvalidInput(format!(
            "{label}: VFS2 directory table ({ndir} entries) lies outside the {:#x} bytes there are",
            d.len()
        )));
    }
    let file_count_at = start + 4 + ndir * 20;
    let nfile = field_u32(d, file_count_at, &format!("{label} VFS2 file count"))? as usize;
    let file_off = file_count_at + 4;
    if nfile > (d.len().saturating_sub(file_off + 4)) / 24 {
        return Err(PolarError::InvalidInput(format!(
            "{label}: VFS2 file table ({nfile} entries) lies outside the {:#x} bytes there are",
            d.len()
        )));
    }
    let wide_at = file_off + nfile * 40;
    let mut wide = false;
    if v3 && wide_at + 8 <= d.len() {
        let ptr = le_u64(d, wide_at).unwrap_or(0) as usize;
        if ptr >= wide_at + 8
            && ptr + 4 <= d.len()
            && le_u32(d, ptr).map(|v| v as usize) == Some(nfile)
        {
            wide = true;
        }
    }
    let names_off_at = if wide { wide_at } else { file_off + nfile * 24 };
    let names_off = if wide {
        field_u64(d, names_off_at, &format!("{label} VFS name table offset"))? as usize
    } else {
        field_u32(d, names_off_at, &format!("{label} VFS name table offset"))? as usize
    };
    let data_start = (names_off_at + if wide { 8 } else { 4 } + align - 1) & !(align - 1);
    let data_end = if names_off != 0 { names_off } else { d.len() };
    if names_off != 0 && (names_off < data_start || names_off > d.len()) {
        return Err(PolarError::InvalidInput(format!(
            "{label}: VFS2 name table offset {names_off:#x} lies outside [{data_start:#x}, {:#x}]",
            d.len()
        )));
    }

    let mut parents = Vec::with_capacity(ndir);
    for i in 0..ndir {
        let p = le_i32(d, start + 4 + i * 20 + 8).unwrap_or(-1);
        if p < -1 || p >= ndir as i32 {
            return Err(PolarError::InvalidInput(format!(
                "{label}: VFS2 directory {i} has out-of-range parent {p}"
            )));
        }
        parents.push(p);
    }

    let (fnames, dnames) = if names_off != 0 {
        let mut tpos = names_off;
        let nf = field_u32(d, tpos, &format!("{label} VFS2 file name count"))? as usize;
        tpos += 4;
        if nf != nfile {
            return Err(PolarError::InvalidInput(format!(
                "{label}: VFS2 file name count {nf} does not match file count {nfile}"
            )));
        }
        let mut fns = Vec::with_capacity(nf);
        for i in 0..nf {
            let ln = field_u32(d, tpos, &format!("{label} VFS2 file name #{i} length"))? as usize;
            tpos += 4;
            let b = span(d, tpos, ln, &format!("{label}: VFS2 file name #{i}"))?;
            fns.push(String::from_utf8_lossy(b).into_owned());
            tpos += ln;
        }
        let nd = field_u32(d, tpos, &format!("{label} VFS2 directory name count"))? as usize;
        tpos += 4;
        if nd != ndir {
            return Err(PolarError::InvalidInput(format!(
                "{label}: VFS2 directory name count {nd} does not match directory count {ndir}"
            )));
        }
        let mut dns = Vec::with_capacity(nd);
        for i in 0..nd {
            let ln =
                field_u32(d, tpos, &format!("{label} VFS2 directory name #{i} length"))? as usize;
            tpos += 4;
            let b = span(d, tpos, ln, &format!("{label}: VFS2 directory name #{i}"))?;
            dns.push(String::from_utf8_lossy(b).into_owned());
            tpos += ln;
        }
        (Some(fns), Some(dns))
    } else {
        (None, None)
    };

    let mut dir_cache: BTreeMap<usize, String> = BTreeMap::new();
    let mut dir_path = |idx: usize, dns: &[String]| -> Result<String> {
        if let Some(v) = dir_cache.get(&idx) {
            return Ok(v.clone());
        }
        let mut parts = Vec::new();
        let mut cur = idx as i32;
        let mut seen = HashSet::new();
        while cur >= 0 {
            let cu = cur as usize;
            if !seen.insert(cu) {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: VFS2 directory parent cycle at {cu}"
                )));
            }
            if !dns[cu].is_empty() {
                parts.push(dns[cu].as_str());
            }
            cur = parents[cu];
        }
        parts.reverse();
        let res = parts.join("/");
        dir_cache.insert(idx, res.clone());
        Ok(res)
    };

    let mut found = Vec::new();
    let data_span = data_end - data_start;
    let rec_sz = if wide { 40usize } else { 24usize };
    for i in 0..nfile {
        let base = file_off + i * rec_sz;
        let (off, sz, raw, flg, dir_idx) = if wide {
            (
                le_u64(d, base).unwrap_or(0) as usize,
                le_u64(d, base + 8).unwrap_or(0) as usize,
                le_u64(d, base + 16).unwrap_or(0) as usize,
                le_u32(d, base + 32).unwrap_or(0),
                le_u32(d, base + 36).unwrap_or(0) as usize,
            )
        } else {
            (
                le_u32(d, base + 16).unwrap_or(0) as usize,
                le_u32(d, base + 20).unwrap_or(0) as usize,
                0usize,
                le_u32(d, base + 8).unwrap_or(0),
                le_u32(d, base + 12).unwrap_or(0) as usize,
            )
        };
        if ndir > 0 && dir_idx >= ndir {
            return Err(PolarError::InvalidInput(format!(
                "{label}: VFS2 entry #{i} names directory {dir_idx} of {ndir}"
            )));
        }
        let where_s = match (&fnames, &dnames) {
            (Some(fns), Some(dns)) => {
                let dn = if ndir > 0 {
                    dir_path(dir_idx, dns)?
                } else {
                    String::new()
                };
                if dn.is_empty() {
                    fns[i].clone()
                } else {
                    format!("{dn}/{}", fns[i])
                }
            }
            _ => format!("#{i}"),
        };
        if off > data_span || sz > data_span - off {
            return Err(PolarError::InvalidInput(format!(
                "{label}: VFS2 entry {where_s} ({sz:#x} bytes at {off:#x}) lies outside the {data_span:#x}-byte data section"
            )));
        }
        let at = data_start + off;
        let mode = flg & 7;
        let slice = &d[at..at + sz];
        if wide {
            let lower = where_s.to_ascii_lowercase();
            if !(lower.ends_with(".vs")
                || lower.ends_with(".ps")
                || lower.ends_with(".gs")
                || lower.ends_with(".cs")
                || lower.ends_with(".cache"))
            {
                continue;
            }
            if raw == 0 || raw > (128 << 20) {
                return Err(PolarError::InvalidInput(format!(
                    "{label}/{where_s}: invalid VFS3 decoded length {raw}"
                )));
            }
            let body = if mode == 0 && sz == raw {
                slice.to_vec()
            } else if mode == 3 {
                zstd_block(slice, raw, &format!("{label}/{where_s}"))?
            } else {
                return Err(PolarError::InvalidInput(format!(
                    "{label}/{where_s}: invalid VFS3 encoding {mode} or stored length {sz}"
                )));
            };
            found.extend(glslc_shaders(
                &body,
                &format!("{label}/{where_s}"),
                true,
                &[],
                None,
                None,
            )?);
            continue;
        }
        if v3 {
            if !where_s.ends_with(".pac") {
                continue;
            }
            let body = vfs3::vfs_pack_decode(slice, mode, &format!("{label}/{where_s}"))?;
            found.extend(glslc_shaders(
                &body,
                &format!("{label}/{where_s}"),
                false,
                &[],
                None,
                None,
            )?);
            continue;
        }
        let body = match mode {
            0 => {
                if sz < 0x48 || slice.get(..4) != Some(&GLSLC_MAGIC) {
                    continue;
                }
                slice.to_vec()
            }
            1 => {
                if sz < 0x48 {
                    continue;
                }
                let head_inv = [!slice[0], !slice[1], !slice[2], !slice[3]];
                if head_inv != GLSLC_MAGIC {
                    continue;
                }
                slice.iter().map(|&b| !b).collect()
            }
            2 => {
                if sz < 6 {
                    return Err(PolarError::InvalidInput(format!(
                        "{label}: VFS2 compressed entry {where_s} is shorter than its 4-byte length and zlib header ({sz} bytes)"
                    )));
                }
                let ulen = le_u32(slice, 0).unwrap_or(0) as usize;
                let probe = &slice[4..slice.len().min(4 + 4096)];
                let head = zlib_peek(probe, 4).ok_or_else(|| {
                    PolarError::InvalidInput(format!(
                        "{label}: VFS2 entry {where_s} has an invalid zlib stream"
                    ))
                })?;
                if head.as_slice() != GLSLC_MAGIC {
                    continue;
                }
                if ulen <= 0x760 || ulen > VFS2_MAX {
                    return Err(PolarError::InvalidInput(format!(
                        "{label}: VFS2 shader entry {where_s} declares {ulen:#x} inflated bytes (outside (0x760, {VFS2_MAX:#x}])"
                    )));
                }
                let Some((dec, consumed)) = zlib_decompress_one(&slice[4..], ulen) else {
                    return Err(PolarError::InvalidInput(format!(
                        "{label}: VFS2 shader entry {where_s} failed to inflate"
                    )));
                };
                if consumed != slice.len() - 4 || dec.len() != ulen {
                    return Err(PolarError::InvalidInput(format!(
                        "{label}: VFS2 shader entry {where_s} inflated to {} bytes (expected {ulen})",
                        dec.len()
                    )));
                }
                dec
            }
            _ => {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: VFS2 entry {where_s} uses unsupported encoding mode {mode} (flags {flg:#x})"
                )))
            }
        };
        found.extend(glslc_shaders(
            &body,
            &format!("{label}/{where_s}"),
            true,
            &[],
            None,
            None,
        )?);
    }
    Ok(found)
}

// ============================================================================
// ZIP / VZIP / Viper (zero-copy over ReadAt, supports Zip64, Viper LZ4, CryEngine backslashes)
// ============================================================================

pub const ZIP_MAGIC: &[u8; 4] = b"PK\x03\x04";
pub const VZIP_MAGIC: &[u8; 4] = b"VZIP";
const VIPER_CHUNK: usize = 0x10000;

#[derive(Debug, Clone)]
pub struct ZipEntry {
    pub name: String,
    pub compress_type: u16,
    pub flags: u16,
    pub crc: u32,
    pub compress_size: u64,
    pub file_size: u64,
    pub header_offset: u64,
}

/// Parse ZIP central directory directly over `ReadAt` (supports ZIP64 and `VZIP` prefixed archives).
pub fn zip_entries(reader: &dyn ReadAt) -> Result<Vec<ZipEntry>> {
    let total = reader.len();
    if total < 22 {
        return Err(PolarError::InvalidInput(format!(
            "{}: truncated zip",
            reader.label()
        )));
    }
    let tail_len = total.min(65536 + 22) as usize;
    let tail_off = total - tail_len as u64;
    let tail = reader.read_range(tail_off, tail_len)?;

    let eocd_rel = (0..=tail_len - 22)
        .rev()
        .find(|&i| {
            &tail[i..i + 4] == b"PK\x05\x06"
                && i + 22 + usize::from(le_u16(&tail, i + 20).unwrap_or(0)) == tail_len
        })
        .ok_or_else(|| PolarError::InvalidInput(format!("{}: not a zip file", reader.label())))?;
    let eocd_abs = tail_off + eocd_rel as u64;
    let mut cd_entries = u64::from(le_u16(&tail, eocd_rel + 10).unwrap_or(0));
    let mut cd_size = u64::from(le_u32(&tail, eocd_rel + 12).unwrap_or(0));
    let mut cd_off = u64::from(le_u32(&tail, eocd_rel + 16).unwrap_or(0));

    // Check ZIP64 EOCD locator immediately before EOCD.
    if eocd_abs >= 20 {
        let loc = reader.read_range(eocd_abs - 20, 20)?;
        if &loc[..4] == b"PK\x06\x07" {
            let z64_off = le_u64(&loc, 8).unwrap_or(0);
            let z64 = reader.read_range(z64_off, 56)?;
            if &z64[..4] == b"PK\x06\x06" {
                cd_entries = le_u64(&z64, 32).unwrap_or(cd_entries);
                cd_size = le_u64(&z64, 40).unwrap_or(cd_size);
                cd_off = le_u64(&z64, 48).unwrap_or(cd_off);
            }
        }
    }

    let cd = reader.read_range(cd_off, cd_size as usize)?;
    let mut out = Vec::with_capacity(cd_entries as usize);
    let mut p = 0usize;
    while p + 46 <= cd.len() {
        if &cd[p..p + 4] != b"PK\x01\x02" {
            break;
        }
        let flags = le_u16(&cd, p + 8).unwrap_or(0);
        let compress_type = le_u16(&cd, p + 10).unwrap_or(0);
        let crc = le_u32(&cd, p + 16).unwrap_or(0);
        let mut compress_size = u64::from(le_u32(&cd, p + 20).unwrap_or(0));
        let mut file_size = u64::from(le_u32(&cd, p + 24).unwrap_or(0));
        let nlen = le_u16(&cd, p + 28).unwrap_or(0) as usize;
        let xlen = le_u16(&cd, p + 30).unwrap_or(0) as usize;
        let clen = le_u16(&cd, p + 32).unwrap_or(0) as usize;
        let mut header_offset = u64::from(le_u32(&cd, p + 42).unwrap_or(0));
        let name_b = span(&cd, p + 46, nlen, reader.label())?;
        let name = String::from_utf8_lossy(name_b).into_owned();
        let extra = span(&cd, p + 46 + nlen, xlen, reader.label())?;
        let mut ep = 0usize;
        while ep + 4 <= extra.len() {
            let tag = le_u16(extra, ep).unwrap_or(0);
            let sz = le_u16(extra, ep + 2).unwrap_or(0) as usize;
            if tag == 1 && ep + 4 + sz <= extra.len() {
                let mut zp = ep + 4;
                if file_size == 0xffff_ffff && zp + 8 <= ep + 4 + sz {
                    file_size = le_u64(extra, zp).unwrap_or(file_size);
                    zp += 8;
                }
                if compress_size == 0xffff_ffff && zp + 8 <= ep + 4 + sz {
                    compress_size = le_u64(extra, zp).unwrap_or(compress_size);
                    zp += 8;
                }
                if header_offset == 0xffff_ffff && zp + 8 <= ep + 4 + sz {
                    header_offset = le_u64(extra, zp).unwrap_or(header_offset);
                }
            }
            ep += 4 + sz;
        }
        p += 46 + nlen + xlen + clen;
        if name.ends_with('/') {
            continue;
        }
        out.push(ZipEntry {
            name,
            compress_type,
            flags,
            crc,
            compress_size,
            file_size,
            header_offset,
        });
    }
    Ok(out)
}

/// Read one ZIP member over `ReadAt` (handles stored, Deflate, Viper linked-LZ4 chunks, and CryEngine backslash local names).
pub fn zip_read_member(reader: &dyn ReadAt, info: &ZipEntry) -> Result<Vec<u8>> {
    if (info.flags & 1) != 0 {
        return Err(PolarError::InvalidInput(format!(
            "{}: encrypted member",
            info.name
        )));
    }
    let h = reader.read_range(info.header_offset, 30)?;
    if &h[..4] != ZIP_MAGIC {
        return Err(PolarError::InvalidInput(format!(
            "{}/{}: no local header at {:#x}",
            reader.label(),
            info.name,
            info.header_offset
        )));
    }
    let method = le_u16(&h, 8).unwrap_or(0);
    if method != info.compress_type {
        return Err(PolarError::InvalidInput(format!(
            "{}: local header compression method {method} differs from directory {}",
            info.name, info.compress_type
        )));
    }
    let nlen = le_u16(&h, 26).unwrap_or(0) as usize;
    let xlen = le_u16(&h, 28).unwrap_or(0) as usize;
    let local_raw = reader.read_range(info.header_offset + 30, nlen)?;
    let local_name = String::from_utf8_lossy(&local_raw);
    if local_name.replace('\\', "/") != info.name.replace('\\', "/") {
        return Err(PolarError::InvalidInput(format!(
            "{}: the local header names {local_name:?}",
            info.name
        )));
    }
    let data_off = info.header_offset + 30 + (nlen + xlen) as u64;
    let d = reader.read_range(data_off, info.compress_size as usize)?;
    let u = info.file_size as usize;

    let out = if info.compress_type == 0 && info.compress_size != info.file_size {
        // Viper 64 KiB linked LZ4 chunks (Star Fox's data.zip)
        let mut out = Vec::with_capacity(u);
        let mut off = 0usize;
        while off + 4 <= d.len() && out.len() < u {
            let n = le_u32(&d, off).unwrap_or(0) as usize;
            off += 4;
            let want = VIPER_CHUNK.min(u - out.len());
            if n == 0 || n > d.len() - off {
                return Err(PolarError::InvalidInput(format!(
                    "{}: LZ4 chunk of {n} bytes at {:#x} runs past the member ({} bytes)",
                    info.name,
                    off - 4,
                    d.len()
                )));
            }
            if n == want {
                out.extend_from_slice(&d[off..off + n]);
            } else {
                let dict = if out.is_empty() {
                    None
                } else {
                    Some(&out[out.len().saturating_sub(VIPER_CHUNK)..])
                };
                let dec = lz4_decompress_block(
                    &d[off..off + n],
                    want,
                    dict,
                    &format!("{}: LZ4 chunk at {:#x}", info.name, off - 4),
                )?;
                out.extend_from_slice(&dec);
            }
            off += n;
        }
        if off != d.len() || out.len() != u {
            return Err(PolarError::InvalidInput(format!(
                "{}: the LZ4 chunks make {} of {u} bytes from {off} of {}",
                info.name,
                out.len(),
                d.len()
            )));
        }
        out
    } else if info.compress_type == 0 {
        d[..d.len().min(u)].to_vec()
    } else if info.compress_type == 8 {
        raw_deflate_decompress(&d, Some(u + 1), &info.name)?
    } else {
        return Err(PolarError::InvalidInput(format!(
            "{}: compression method {}, not stored or Deflate",
            info.name, info.compress_type
        )));
    };

    if out.len() != u || crc32fast::hash(&out) != info.crc {
        return Err(PolarError::InvalidInput(format!(
            "{}: {} of {u} bytes, or a CRC mismatch",
            info.name,
            out.len()
        )));
    }
    Ok(out)
}

/// Star Fox `_vrender_shader_binary_t` NVN2 shader binary.
pub fn viper_shader(d: &[u8], label: &str) -> Result<Option<Vec<ShaderItem>>> {
    if d.len() < 0x18 + NVN2_KEY_CTL || d.get(..4) != Some(&GLSLC_MAGIC) {
        return Ok(None);
    }
    let ncode = le_u32(d, 4).unwrap_or(0) as usize;
    let nctl = le_u32(d, 8).unwrap_or(0) as usize;
    if 0x18usize
        .checked_add(ncode)
        .and_then(|x| x.checked_add(nctl))
        != Some(d.len())
        || ncode == 0
        || nctl == 0
    {
        return Ok(None);
    }
    let code = &d[0x18..0x18 + ncode];
    let ctl = &d[0x18 + ncode..];
    if !nvn2_ctl(ctl) {
        return Ok(None);
    }
    let st = nvn2_stage(ctl, code).ok_or_else(|| {
        PolarError::InvalidInput(format!("{label}: a shader binary of no known stage"))
    })?;
    if let Some(why) = check(st, ctl, code) {
        return Err(PolarError::InvalidInput(format!("{label} ({st}): {why}")));
    }
    Ok(Some(vec![ShaderItem {
        where_label: format!("{label}#VIPER"),
        stage: st,
        ctl: ctl.to_vec(),
        code: code.to_vec(),
    }]))
}

pub fn zip_shaders(
    ctx: &ScanContext,
    reader: &dyn ReadAt,
    rel: &str,
    entries: &[ZipEntry],
    out: &mut Shaders,
) -> Result<()> {
    for info in entries {
        ctx.cancel.check()?;
        let d = zip_read_member(reader, info)?;
        let before = out.len();
        let mlabel = format!("/{rel}/{}", info.name);
        scan_blob(ctx, &d, &mlabel, out, 0, None, None)?;
        if out.len() == before
            && d.get(..4) != Some(b"MSHD")
            && memmem::find(&d, &GLSLC_MAGIC).is_some()
        {
            out.extend_items(glslc_shaders(&d, &mlabel, false, &[], None, None)?)?;
        }
    }
    Ok(())
}

// ============================================================================
// Unreal Engine (UE3, UE4/5 shader code archives & inline packages)
// ============================================================================

pub const UE3_TAG: [u8; 4] = [0xc1, 0x83, 0x2a, 0x9e];

pub fn ue3_chunk(d: &[u8], i: usize, full: bool) -> bool {
    if i + 16 > d.len() || d[i..i + 4] != UE3_TAG {
        return false;
    }
    let bs = le_u32(d, i + 4).unwrap_or(0) as usize;
    let cs = le_u32(d, i + 8).unwrap_or(0) as usize;
    let us = le_u32(d, i + 12).unwrap_or(0) as usize;
    if !(0x1000..=0x40_0000).contains(&bs)
        || (bs & (bs - 1)) != 0
        || cs == 0
        || us == 0
        || us >= 0x4000_0000
    {
        return false;
    }
    !full || i + 16 + 8 * us.div_ceil(bs) + cs <= d.len()
}

pub fn ue3_package(head: &[u8]) -> bool {
    head.len() >= 6
        && head[..4] == UE3_TAG
        && (matches!(le_u16(head, 4), Some(1..0x8000)) || ue3_chunk(head, 0, false))
}

fn ue3_block(ctx: &ScanContext, blk: &[u8], u: usize) -> Result<Vec<u8>> {
    if blk.len() == u {
        return Ok(blk.to_vec());
    }
    if blk.first() == Some(&0x78) {
        if let Ok(dec) = zlib_decompress(blk, "UE3 block") {
            if dec.len() == u {
                return Ok(dec);
            }
        }
    }
    if let Ok(dec) = lz4_decompress_block(blk, u, None, "UE3 block") {
        if dec.len() == u {
            return Ok(dec);
        }
    }
    ctx.oodle.decode(blk, u)
}

pub fn ue3_body(ctx: &ScanContext, d: &[u8], label: &str) -> Result<Vec<u8>> {
    let (mut i, mut out) = if ue3_chunk(d, 0, true) {
        (0usize, Vec::new())
    } else if let Some(rel) = memmem::find(d.get(4..).unwrap_or(&[]), &UE3_TAG) {
        let idx = 4 + rel;
        (idx, d[..idx].to_vec())
    } else {
        return Ok(d.to_vec());
    };
    while i < d.len() {
        if d.get(i..i + 4) != Some(&UE3_TAG) {
            if d[i..].iter().all(|&b| b == 0) {
                break;
            }
            return Err(PolarError::InvalidInput(format!(
                "{label}: no compressed chunk at {i:#x} (the chunks do not run to the end of the package)"
            )));
        }
        if i + 16 > d.len() {
            return Err(PolarError::InvalidInput(format!(
                "{label}: truncated compressed chunk header at {i:#x}"
            )));
        }
        let bs = le_u32(d, i + 4).unwrap_or(0) as usize;
        let us = le_u32(d, i + 12).unwrap_or(0) as usize;
        if bs == 0 {
            return Err(PolarError::InvalidInput(format!(
                "{label}: chunk at {i:#x} has block size 0"
            )));
        }
        let nb = us.div_ceil(bs);
        let mut o = i + 16 + 8 * nb;
        for k in 0..nb {
            let c = field_u32(d, i + 16 + 8 * k, label)? as usize;
            let u = field_u32(d, i + 16 + 8 * k + 4, label)? as usize;
            let blk = span(d, o, c, &format!("{label} chunk at {i:#x} block {k}"))?;
            out.extend_from_slice(&ue3_block(ctx, blk, u)?);
            o += c;
        }
        i = o;
    }
    Ok(out)
}

pub fn ue3_shaders(d: &[u8], label: &str) -> Result<Vec<ShaderItem>> {
    let mut out = Vec::new();
    for c in memmem::find_iter(d, &CTL_MAGIC) {
        if c + 0x708 > d.len() {
            continue;
        }
        let n = le_u32(d, c + 0x704).unwrap_or(0) as usize;
        if n > c {
            continue;
        }
        let a = c - n;
        if a < 12 || !matches!(d.get(a..a + 4), Some(m) if m == GFX_MAGIC || m == CS_MAGIC) {
            continue;
        }
        let nctl = [4usize, 8].into_iter().find_map(|k| {
            let pos = a.checked_sub(k + 4)?;
            let ln = le_u32(d, pos)? as usize;
            let lc = le_u32(d, pos + 4)? as usize;
            if ln == n && (0x760..=0x1000).contains(&lc) {
                Some(lc)
            } else {
                None
            }
        });
        let Some(nctl) = nctl else {
            continue;
        };
        if c + nctl > d.len() {
            continue;
        }
        let ctl = &d[c..c + nctl];
        let code = &d[a..c];
        let st = if code.get(..4) == Some(&CS_MAGIC) {
            Some("cs")
        } else {
            sph_stage(code)
        }
        .ok_or_else(|| {
            PolarError::InvalidInput(format!(
                "{label}: shader record at {c:#x}: no stage in the code area header"
            ))
        })?;
        if let Some(why) = check(st, ctl, code) {
            return Err(PolarError::InvalidInput(format!(
                "{label}: shader record at {c:#x} ({st}): {why}"
            )));
        }
        out.push(ShaderItem {
            where_label: format!("{label}#UE3@{c:x}"),
            stage: st,
            ctl: ctl.to_vec(),
            code: code.to_vec(),
        });
    }

    // LZ4-compressed UE3 records (Outlast)
    let mut skip_until = 0usize;
    for pos in memchr::memchr_iter(0x08, d) {
        if pos < 3 {
            continue;
        }
        let lo = d[pos - 1];
        if !matches!(lo, 0x48 | 0x50 | 0x80 | 0x8c) {
            continue;
        }
        let off = pos - 3;
        if off < skip_until || off < 4 || off + 8 > d.len() {
            continue;
        }
        let code_len = le_u16(d, off).unwrap_or(0) as usize;
        let ctl_len_v = le_u16(d, off + 2).unwrap_or(0) as usize;
        let extra = le_u16(d, off + 6).unwrap_or(0) as usize;
        if !(0x80..=0xf800).contains(&code_len) || extra >= 512 {
            continue;
        }
        let arr_len = le_u32(d, off - 4).unwrap_or(0) as usize;
        let hdr = 8 + 2 * extra;
        if arr_len <= hdr || arr_len >= 0x10000 || off + arr_len > d.len() {
            continue;
        }
        let Ok(raw) = lz4_decompress_block(
            &d[off + hdr..off + arr_len],
            code_len + ctl_len_v,
            None,
            "UE3 LZ4",
        ) else {
            continue;
        };
        if raw.len() != code_len + ctl_len_v {
            continue;
        }
        let code = &raw[..code_len];
        let ctl = &raw[code_len..];
        if !matches!(code.get(..4), Some(m) if m == GFX_MAGIC || m == CS_MAGIC)
            || ctl.get(..4) != Some(&CTL_MAGIC)
            || ctl.len() < 0x708
            || le_u32(ctl, 0x704).map(|v| v as usize) != Some(code_len)
        {
            continue;
        }
        let st = if code.get(..4) == Some(&CS_MAGIC) {
            Some("cs")
        } else {
            sph_stage(code)
        };
        if let Some(st) = st {
            if check(st, ctl, code).is_none() {
                out.push(ShaderItem {
                    where_label: format!("{label}#UE3@{off:x}"),
                    stage: st,
                    ctl: ctl.to_vec(),
                    code: code.to_vec(),
                });
                skip_until = off + arr_len;
            }
        }
    }
    Ok(out)
}

fn ue_tag_stage(tag: &str) -> Option<&'static str> {
    match tag {
        "SV" => Some("vs"),
        "SH" => Some("hs"),
        "SD" => Some("ds"),
        "SG" => Some("gs"),
        "SP" => Some("ps"),
        "SC" => Some("cs"),
        _ => None,
    }
}

fn is_ue_rt_tag(tag: &[u8]) -> bool {
    matches!(tag, b"S3" | b"S2" | b"S1")
}

/// Extract shaders from a decoded UE `.ushaderbytecode` archive (`shader_split.py::ue_shaders`).
pub fn ue_shaders(d: &[u8], label: &str) -> Result<Vec<ShaderItem>> {
    let a = uepak::parse_archive(d, label)?;
    let mut out = Vec::with_capacity(a.shaders.len());
    for (i, &(off, size, raw, fr)) in a.shaders.iter().enumerate() {
        if size != raw {
            return Err(PolarError::InvalidInput(format!(
                "{label}: shader {i} is still compressed (an archive the NSP script has not decoded)"
            )));
        }
        let s = span(d, a.code_offset + off as usize, size as usize, label)?;
        if let Some((tag, ctl, code)) = uepak::lslg(s) {
            let st = ue_tag_stage(tag).ok_or_else(|| {
                PolarError::InvalidInput(format!(
                    "{label}: shader {i} has tag {tag} but frequency {fr}"
                ))
            })?;
            if uepak::freq_name(fr) != Some(st) {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: shader {i} has tag {tag} but frequency {fr}"
                )));
            }
            if let Some(why) = check(st, ctl, code) {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: shader {i} ({st}): {why}"
                )));
            }
            out.push(ShaderItem {
                where_label: format!("{label}#UE{i}"),
                stage: st,
                ctl: ctl.to_vec(),
                code: code.to_vec(),
            });
        } else if let Some((_, ctl, code)) = uepak::sage_record(s) {
            let st = nvn2_stage(ctl, code).ok_or_else(|| {
                PolarError::InvalidInput(format!("{label}: shader {i} has unknown NVN2 stage"))
            })?;
            let ok_fr = match fr {
                0 => st == "vs",
                1 => st == "ms",
                2 => st == "ts",
                3 => st == "ps",
                4 => st == "gs",
                5 => st == "cs",
                _ => false,
            };
            if !ok_fr {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: shader {i} is a {st} shader but has frequency {fr}"
                )));
            }
            if let Some(why) = check(st, ctl, code) {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: shader {i} ({st}): {why}"
                )));
            }
            out.push(ShaderItem {
                where_label: format!("{label}#UE{i}"),
                stage: st,
                ctl: ctl.to_vec(),
                code: code.to_vec(),
            });
        } else {
            return Err(PolarError::InvalidInput(format!(
                "{label}: shader {i} is neither an LSLG record nor an NVN2 one"
            )));
        }
    }
    Ok(out)
}

/// Extract inline UE 4.18 / 4.27 / 5.x shaders from cooked packages (`shader_split.py::ue_inline_shaders`).
pub fn ue_inline_shaders(
    ctx: &ScanContext,
    d: &[u8],
    label: &str,
    out: &mut Shaders,
) -> Result<()> {
    let take = |s: &[u8], at: usize, probe: bool, out: &mut Shaders| -> Result<bool> {
        if s.starts_with(b"LSLG") && s.get(4..6).is_some_and(is_ue_rt_tag) {
            let Some(modules) = uepak::lslg_rt_records(s) else {
                if probe {
                    return Ok(false);
                }
                return Err(PolarError::InvalidInput(format!(
                    "{label}: the shader record at {at:#x} has invalid LSLG ray module ranges"
                )));
            };
            let mut items = Vec::with_capacity(modules.len());
            for (j, (ctl, code)) in modules.into_iter().enumerate() {
                let where_s = format!("{label}#UE{at:x}#RT{j}");
                let why = if code.is_empty() {
                    Some("empty code area")
                } else {
                    check("rt", ctl, code)
                };
                if let Some(w) = why {
                    if probe {
                        return Ok(false);
                    }
                    return Err(PolarError::InvalidInput(format!("{where_s}: {w}")));
                }
                items.push(ShaderItem {
                    where_label: where_s,
                    stage: "rt",
                    ctl: ctl.to_vec(),
                    code: code.to_vec(),
                });
            }
            out.extend_items(items)?;
            return Ok(true);
        }
        let (st, ctl, code) = if let Some((tag, ctl, code)) = uepak::lslg(s) {
            let Some(st) = ue_tag_stage(tag) else {
                if probe {
                    return Ok(false);
                }
                return Err(PolarError::InvalidInput(format!(
                    "{label}: the shader record at {at:#x} has stage tag {tag}"
                )));
            };
            (st, ctl, code)
        } else if s.starts_with(b"LSLG") {
            let Some((_, ctl, code)) = uepak::sage_record(s) else {
                if probe {
                    return Ok(false);
                }
                return Err(PolarError::InvalidInput(format!(
                    "{label}: the shader record at {at:#x} is not an LSLG record of the known layout"
                )));
            };
            let st = nvn2_stage(ctl, code);
            let tag = std::str::from_utf8(s.get(4..6).unwrap_or(&[])).unwrap_or("");
            let Some(st) = st.filter(|&st| ue_tag_stage(tag) == Some(st)) else {
                if probe {
                    return Ok(false);
                }
                return Err(PolarError::InvalidInput(format!(
                    "{label}: the shader record at {at:#x} has stage tag {tag} (control says {st:?})"
                )));
            };
            (st, ctl, code)
        } else {
            if probe {
                return Ok(false);
            }
            return Err(PolarError::InvalidInput(format!(
                "{label}: the shader record at {at:#x} is not an LSLG record of the known layout"
            )));
        };
        let why = if code.is_empty() {
            Some("empty code area")
        } else {
            check(st, ctl, code)
        };
        if let Some(w) = why {
            if probe {
                return Ok(false);
            }
            return Err(PolarError::InvalidInput(format!(
                "{label}: shader at {at:#x} ({st}): {w}"
            )));
        }
        out.push(format!("{label}#UE{at:x}"), st, ctl.to_vec(), code.to_vec())?;
        Ok(true)
    };

    // 1. Zlib-compressed LSLG streams (UE 4.18)
    for i in memchr::memchr_iter(0x78, d) {
        let Some(&next) = d.get(i + 1) else {
            break;
        };
        if !matches!(next, 0x01 | 0x5e | 0x9c | 0xda) || i < 4 {
            continue;
        }
        let n = le_u32(d, i - 4).unwrap_or(0) as usize;
        if n < 2 || n > d.len() - i {
            continue;
        }
        let probe = &d[i..i + n.min(4096)];
        let Some(head) = zlib_peek(probe, 4) else {
            continue;
        };
        if head.as_slice() != b"LSLG" {
            continue;
        }
        if let Some((s, consumed)) = zlib_decompress_one(&d[i..i + n], 64 << 20) {
            if consumed == n && s.starts_with(b"LSLG") {
                take(&s, i, false, out)?;
            }
        }
    }

    // 2. Stored & LZ4-compressed LSLG (UE 4.26 / 4.27)
    let lslg_ok = |off: usize, end: usize| -> bool {
        if end.saturating_sub(off) < 16 || d.get(off..off + 4) != Some(b"LSLG") {
            return false;
        }
        if d.get(off + 4..off + 6).is_some_and(is_ue_rt_tag) {
            let Some(rel_k) = memmem::find(&d[off..end], &uepak::CTL_NVN2) else {
                return false;
            };
            let k = off + rel_k;
            return k >= off + 8
                && k.saturating_add(le_u32(d, k - 4).unwrap_or(u32::MAX) as usize) <= end;
        }
        let Some(rel_k) = memmem::find(&d[off..end], &CTL_MAGIC) else {
            return false;
        };
        let k = off + rel_k;
        if k < off + 8 {
            return false;
        }
        let is_nvn2 = d.get(k..k + 8) == Some(&uepak::CTL_NVN2);
        if k + if is_nvn2 { 0x48 } else { 0x708 } > end {
            return false;
        }
        let nctl = le_u32(d, k - 4).unwrap_or(0) as usize;
        let ncode = le_u32(d, k + if is_nvn2 { 0x44 } else { 0x704 }).unwrap_or(0) as usize;
        if ncode + 4 > k {
            return false;
        }
        let c = k - 4 - ncode;
        c >= off + 4 && le_u32(d, c - 4).map(|v| v as usize) == Some(ncode) && k + nctl <= end
    };

    for i in memmem::find_iter(d, b"LSLG") {
        let n = if i >= 4 {
            le_u32(d, i - 4).unwrap_or(0) as usize
        } else {
            0
        };
        let tag_ok = d.get(i + 4..i + 6).is_some_and(|t| {
            is_ue_rt_tag(t) || std::str::from_utf8(t).ok().and_then(ue_tag_stage).is_some()
        });
        if n >= 6
            && n <= d.len() - i
            && tag_ok
            && lslg_ok(i, i + n)
            && take(&d[i..i + n], i, true, out)?
        {
            continue;
        }
        let lo = i.saturating_sub(6).max(4);
        for j in (lo..i).rev() {
            let t = d[j] >> 4;
            let ext = &d[j + 1..i];
            if (t < 15 && !ext.is_empty())
                || (t == 15
                    && (ext.is_empty()
                        || *ext.last().unwrap_or(&0xff) == 0xff
                        || ext[..ext.len() - 1].iter().any(|&x| x != 0xff)))
            {
                continue;
            }
            let n_lz = le_u32(d, j - 4).unwrap_or(0) as usize;
            if n_lz < 8 || n_lz > d.len().saturating_sub(j + 5) {
                continue;
            }
            let raw = le_u32(d, j + n_lz).unwrap_or(0) as usize;
            if !(4..=(1 << 28)).contains(&raw) {
                continue;
            }
            if let Ok(s) = lz4_decompress_block(&d[j..j + n_lz], raw, None, "UE LZ4") {
                if s.len() == raw && s.starts_with(b"LSLG") {
                    take(&s, j, false, out)?;
                    break;
                }
            }
        }
    }

    // 3. Oodle-compressed FShaderMapResourceCode entries (UE 5.1 / 5.4)
    let mut first: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
    let mut prove_err: Option<PolarError> = None;
    let entries = {
        let mut proved = |row: (usize, usize, usize, u8)| -> bool {
            let (at, n, raw, _) = row;
            let s = if n == raw {
                Some(d[at..at + n].to_vec())
            } else {
                match ctx.oodle.decode_supposed(&d[at..at + n], raw) {
                    Ok(v) => v,
                    Err(e) => {
                        prove_err = Some(e);
                        return false;
                    }
                }
            };
            let Some(s) = s else {
                return false;
            };
            if n == raw && uepak::lslg(&s).is_none() && uepak::sage_record(&s).is_none() {
                return false;
            }
            first.insert(at, s);
            true
        };
        uepak::shader_map_entries(d, Some(&mut proved))
    };
    if let Some(e) = prove_err {
        return Err(e);
    }
    for (at, n, raw, f) in entries {
        let s = match first.remove(&at) {
            Some(v) => v,
            None if n == raw => d[at..at + n].to_vec(),
            None => ctx.oodle.decode(&d[at..at + n], raw)?,
        };
        if s.starts_with(b"LSLG") {
            if n != raw {
                take(&s, at, false, out)?;
            }
            continue;
        }
        let Some((_, ctl, code)) = uepak::sage_record(&s) else {
            return Err(PolarError::InvalidInput(format!(
                "{label}: the shader record at {at:#x} (frequency {f}) is not a record of the known layout"
            )));
        };
        let st = nvn2_stage(ctl, code).ok_or_else(|| {
            PolarError::InvalidInput(format!("{label}: shader at {at:#x}: no stage"))
        })?;
        if let Some(why) = check(st, ctl, code) {
            return Err(PolarError::InvalidInput(format!(
                "{label}: shader at {at:#x} ({st}): {why}"
            )));
        }
        out.push(format!("{label}#UE{at:x}"), st, ctl.to_vec(), code.to_vec())?;
    }
    Ok(())
}

/// True for modern Unreal `.pak` (v11) or IoStore containers (`.utoc`/`.ucas`).
pub fn ue_modern_pack(romfs: &RomFs, rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    if lower.ends_with(".ucas") || lower.ends_with(".utoc") {
        return true;
    }
    if !lower.ends_with(".pak") {
        return false;
    }
    romfs
        .open_file(rel)
        .ok()
        .and_then(|fh| uepak::pak_version(&fh).ok())
        == Some(11)
}

// ============================================================================
// Unity (Shader / ComputeShader / TextAsset)
// ============================================================================

const UNITY_NVN2_HDR_LEN: usize = 37 * 4;

pub type UnityStageBlob = (&'static str, Vec<u8>, Vec<u8>);

pub fn unity_program(
    code: &[u8],
    where_label: &str,
    stage: Option<&'static str>,
    nvn2: bool,
) -> Result<Vec<UnityStageBlob>> {
    if !nvn2 && code.len() >= 0x14 && code[0x10..0x14] == CTL_MAGIC {
        let st = stage.ok_or_else(|| {
            PolarError::InvalidInput(format!(
                "{where_label}: pre-2019.3 subprogram whose stage is not in m_ParsedForm"
            ))
        })?;
        let nctl = le_i32(code, 8).unwrap_or(-1);
        let ncode = le_i32(code, 12).unwrap_or(-1);
        if nctl < 0 || ncode < 0 {
            return Err(PolarError::InvalidInput(format!(
                "{where_label} {st}: block out of bounds"
            )));
        }
        let end = 0x10usize
            .saturating_add(nctl as usize)
            .saturating_add(ncode as usize);
        if end > code.len() {
            return Err(PolarError::InvalidInput(format!(
                "{where_label} {st}: block out of bounds"
            )));
        }
        let ctl = &code[0x10..0x10 + nctl as usize];
        let cd = &code[0x10 + nctl as usize..end];
        if let Some(why) = check(st, ctl, cd) {
            return Err(PolarError::InvalidInput(format!(
                "{where_label} {st}: {why}"
            )));
        }
        if end != code.len() {
            return Err(PolarError::InvalidInput(format!(
                "{where_label}: program code is {:#x} bytes, but control section + code area end at {end:#x}",
                code.len()
            )));
        }
        return Ok(vec![(st, ctl.to_vec(), cd.to_vec())]);
    }

    let (count, hdr_len) = if nvn2 {
        (9usize, UNITY_NVN2_HDR_LEN)
    } else {
        (6usize, 24 * 4)
    };
    span(code, 0, hdr_len, where_label)?;
    let start = hdr_len;
    let mut end = hdr_len;
    let mut out = Vec::new();
    for i in 0..count {
        let off = le_i32(code, 4 * (count + i)).unwrap_or(-1);
        let nctl = le_i32(code, 4 * (2 * count + i)).unwrap_or(0);
        let ncode = le_i32(code, 4 * (3 * count + i)).unwrap_or(0);
        if off == -1 {
            continue;
        }
        if off < 0 || nctl < 0 || ncode < 0 {
            return Err(PolarError::InvalidInput(format!(
                "{where_label}: stage {i} block out of bounds"
            )));
        }
        let a = start.saturating_add(off as usize);
        let b = a
            .saturating_add(nctl as usize)
            .saturating_add(ncode as usize);
        if b > code.len() {
            return Err(PolarError::InvalidInput(format!(
                "{where_label}: stage {i} block out of bounds"
            )));
        }
        let ctl = &code[a..a + nctl as usize];
        let cd = &code[a + nctl as usize..b];
        let st = if nvn2 {
            if nvn2_ctl(ctl) {
                nvn2_stage(ctl, cd)
            } else {
                None
            }
            .ok_or_else(|| {
                PolarError::InvalidInput(format!(
                    "{where_label}: stage {i} has no valid NVN2 stage header"
                ))
            })?
        } else {
            *NV_STAGES.get(i).ok_or_else(|| {
                PolarError::InvalidInput(format!("{where_label}: invalid stage index {i}"))
            })?
        };
        if let Some(why) = check(st, ctl, cd) {
            return Err(PolarError::InvalidInput(format!(
                "{where_label} {st}: {why}"
            )));
        }
        out.push((st, ctl.to_vec(), cd.to_vec()));
        end = end.max(b);
    }
    if end != code.len() {
        return Err(PolarError::InvalidInput(format!(
            "{where_label}: program code is {:#x} bytes, but the stage blocks end at {end:#x}",
            code.len()
        )));
    }
    Ok(out)
}

fn val_map_get<'a>(v: &'a unityfs::Value, key: &str) -> Option<&'a unityfs::Value> {
    v.get(key)
}

fn val_list(v: &unityfs::Value) -> &[unityfs::Value] {
    v.as_array().unwrap_or(&[])
}

fn val_str(v: &unityfs::Value) -> &str {
    v.as_str().unwrap_or("")
}

fn val_i64(v: &unityfs::Value) -> Option<i64> {
    match v {
        unityfs::Value::Int(i) => Some(*i),
        unityfs::Value::Uint(u) => i64::try_from(*u).ok(),
        _ => None,
    }
}

fn val_bytes(v: &unityfs::Value) -> &[u8] {
    v.as_bytes().unwrap_or(&[])
}

pub fn unity_stages(o: &unityfs::Value) -> BTreeMap<usize, &'static str> {
    let mut m = BTreeMap::new();
    let Some(pf) = val_map_get(o, "m_ParsedForm") else {
        return m;
    };
    let Some(subs) = val_map_get(pf, "m_SubShaders") else {
        return m;
    };
    for sub in val_list(subs) {
        let Some(passes) = val_map_get(sub, "m_Passes") else {
            continue;
        };
        for p in val_list(passes) {
            for (field, st) in [
                ("progVertex", "vs"),
                ("progFragment", "ps"),
                ("progGeometry", "gs"),
                ("progHull", "hs"),
                ("progDomain", "ds"),
            ] {
                if let Some(prog) = val_map_get(p, field) {
                    if let Some(sps) = val_map_get(prog, "m_SubPrograms") {
                        for sp in val_list(sps) {
                            if let Some(idx) = val_map_get(sp, "m_BlobIndex").and_then(val_i64) {
                                if let Ok(u) = usize::try_from(idx) {
                                    m.entry(u).or_insert(st);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    m
}

pub fn unity_code_blobs(o: &unityfs::Value) -> Option<BTreeSet<usize>> {
    let pf = val_map_get(o, "m_ParsedForm")?;
    let subs = val_map_get(pf, "m_SubShaders")?;
    let mut has_param_blobs = false;
    let mut keep = BTreeSet::new();
    for sub in val_list(subs) {
        let Some(passes) = val_map_get(sub, "m_Passes") else {
            continue;
        };
        for p in val_list(passes) {
            for field in [
                "progVertex",
                "progFragment",
                "progGeometry",
                "progHull",
                "progDomain",
            ] {
                if let Some(prog) = val_map_get(p, field) {
                    if val_map_get(prog, "m_ParameterBlobIndices").is_some() {
                        has_param_blobs = true;
                    }
                    if let Some(tiers) = val_map_get(prog, "m_PlayerSubPrograms") {
                        for tier in val_list(tiers) {
                            for sp in val_list(tier) {
                                if let Some(idx) = val_map_get(sp, "m_BlobIndex").and_then(val_i64)
                                {
                                    if let Ok(u) = usize::try_from(idx) {
                                        keep.insert(u);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    if has_param_blobs {
        Some(keep)
    } else {
        None
    }
}

/// Extract Unity shaders, compute shaders, and GLSLC TextAssets from a UnityFS bundle or serialized file.
/// Returns legacy pass pairs; propagates `NO_TREE:` error if serialized file lacks type trees.
pub fn unity_shaders(
    ctx: &ScanContext,
    d: &[u8],
    label: &str,
    out: &mut Shaders,
    trees: &mut unityfs::TypeTreeMap,
) -> Result<BTreeSet<(String, String)>> {
    let common = ctx.unity_common.as_ref().ok_or_else(|| {
        PolarError::InvalidInput(format!(
            "{label}: a Unity asset, but main has no Unity common string table"
        ))
    })?;
    let mut pairs = BTreeSet::new();
    let mut empty = Vec::new();
    let sers: Vec<(String, Vec<u8>)> = if d.get(..8) == Some(b"UnityFS\0") {
        unityfs::bundle_files(d, true)?
    } else {
        vec![(String::new(), d.to_vec())]
    };

    for (node, x) in &sers {
        if !unityfs::is_serialized(x) {
            continue;
        }
        let base = if node.is_empty() {
            label.to_owned()
        } else {
            format!("{label}:{node}")
        };
        let mut class_set = BTreeSet::new();
        class_set.insert(unityfs::CLASS_SHADER);
        for (_, _, o) in unityfs::serialized_objects(x, common, Some(&class_set), Some(trees))? {
            let name = val_map_get(&o, "m_ParsedForm")
                .and_then(|pf| val_map_get(pf, "m_Name"))
                .or_else(|| val_map_get(&o, "m_Name"))
                .map(val_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("?");
            let stages = unity_stages(&o);
            let keep_blobs = unity_code_blobs(&o);
            let mut legacy: BTreeMap<(i64, usize), UnityStageBlob> = BTreeMap::new();
            for (plat, k, sp) in unityfs::shader_programs(&o, keep_blobs.as_ref())? {
                let where_s = format!("{base}#{name}#var{plat}.{k}");
                let code = if sp.is_empty() {
                    &[][..]
                } else {
                    unityfs::subprogram(&sp)?.code
                };
                if code.is_empty() {
                    empty.push(where_s);
                    continue;
                }
                let progs = unity_program(code, &where_s, stages.get(&k).copied(), plat == 27)?;
                for (st, ctl, cd) in &progs {
                    out.push(where_s.clone(), st, ctl.clone(), cd.clone())?;
                }
                if code.len() >= 0x14 && code[0x10..0x14] == CTL_MAGIC {
                    if let Some(first) = progs.into_iter().next() {
                        legacy.insert((i64::from(plat), k), first);
                    }
                }
            }
            // Legacy pass pairs (pixel_input_cover per pass and platform)
            if !legacy.is_empty() {
                let plats: BTreeSet<i64> = legacy.keys().map(|&(p, _)| p).collect();
                if let Some(subs) =
                    val_map_get(&o, "m_ParsedForm").and_then(|pf| val_map_get(pf, "m_SubShaders"))
                {
                    for sub in val_list(subs) {
                        if let Some(passes) = val_map_get(sub, "m_Passes") {
                            for p in val_list(passes) {
                                for &plat in &plats {
                                    let mut vs_keys = BTreeSet::new();
                                    let mut ps_codes: BTreeMap<String, &[u8]> = BTreeMap::new();
                                    for (field, stage) in
                                        [("progVertex", "vs"), ("progFragment", "ps")]
                                    {
                                        if let Some(sps) = val_map_get(p, field)
                                            .and_then(|pr| val_map_get(pr, "m_SubPrograms"))
                                        {
                                            for sp in val_list(sps) {
                                                if let Some(idx) = val_map_get(sp, "m_BlobIndex")
                                                    .and_then(val_i64)
                                                    .and_then(|v| usize::try_from(v).ok())
                                                {
                                                    if let Some((st, ctl, cd)) =
                                                        legacy.get(&(plat, idx))
                                                    {
                                                        if *st == stage {
                                                            let key = skey(ctl, cd, ctx.key_skip);
                                                            if stage == "vs" {
                                                                vs_keys.insert(key);
                                                            } else {
                                                                ps_codes.insert(key, cd.as_slice());
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    let cover = pixel_input_cover(&ps_codes);
                                    for v in &vs_keys {
                                        for f in &cover {
                                            pairs.insert((v.clone(), f.clone()));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // ComputeShader objects (class 72)
        let mut cs_set = BTreeSet::new();
        cs_set.insert(unityfs::CLASS_COMPUTE_SHADER);
        match unityfs::serialized_objects(x, common, Some(&cs_set), Some(trees)) {
            Ok(objs) => {
                let mut empty_cs = Vec::new();
                for (_, _, o) in objs {
                    let oname = val_map_get(&o, "m_Name").map(val_str).unwrap_or("?");
                    for v in val_map_get(&o, "variants").map(val_list).unwrap_or(&[]) {
                        let target_renderer = val_map_get(v, "targetRenderer")
                            .and_then(val_i64)
                            .unwrap_or(0);
                        for k in val_map_get(v, "kernels").map(val_list).unwrap_or(&[]) {
                            let kname = val_map_get(k, "name").map(val_str).unwrap_or("?");
                            let variants: Vec<&unityfs::Value> =
                                if let Some(uv) = val_map_get(k, "uniqueVariants") {
                                    val_list(uv).iter().collect()
                                } else if let Some(vm) = val_map_get(k, "variantMap") {
                                    val_list(vm)
                                        .iter()
                                        .filter_map(|p| val_map_get(p, "second"))
                                        .collect()
                                } else {
                                    vec![k]
                                };
                            for (i, u) in variants.into_iter().enumerate() {
                                let where_s = format!("{base}#{oname}#{kname}.{i}");
                                let code = val_map_get(u, "code").map(val_bytes).unwrap_or(&[]);
                                if code.is_empty() {
                                    empty_cs.push(where_s);
                                    continue;
                                }
                                let nvn2 = target_renderer == 29
                                    && code
                                        .get(UNITY_NVN2_HDR_LEN..UNITY_NVN2_HDR_LEN + NVN2_KEY_CTL)
                                        .is_some_and(nvn2_ctl);
                                for (st, ctl, cd) in
                                    unity_program(code, &where_s, Some("cs"), nvn2)?
                                {
                                    out.push(where_s.clone(), st, ctl, cd)?;
                                }
                            }
                        }
                    }
                }
                if !empty_cs.is_empty() {
                    let _ = ctx.log.emit_line(&format!(
                        "unity compute: {} kernel variant(s) without code left out (first: {})",
                        empty_cs.len(),
                        empty_cs[0]
                    ));
                }
            }
            Err(e) if unityfs::is_no_tree_error(&e) => {
                if ctx.unity_trees.is_empty() {
                    return Err(e);
                }
                let _ = ctx.log.emit_red(&format!(
                    "{base}: ComputeShader objects that no bundle lends a type tree to and unityfs has no layout for, their kernels are left out ({e})"
                ));
            }
            Err(e) => return Err(e),
        }

        // TextAsset GLSLC outputs
        if memmem::find(x, &GLSLC_MAGIC).is_some() {
            for (_, tname, body) in unityfs::text_assets(x, common)? {
                if memmem::find(body, &GLSLC_MAGIC).is_some() {
                    out.extend_items(glslc_shaders(
                        body,
                        &format!("{base}#{tname}"),
                        false,
                        &[],
                        None,
                        None,
                    )?)?;
                }
            }
        }
    }

    if !empty.is_empty() {
        let _ = ctx.log.emit_line(&format!(
            "unity shaders: {} subprogram(s) without code left out (first: {})",
            empty.len(),
            empty[0]
        ));
    }
    Ok(pairs)
}

// ============================================================================
// TT Games (`ttdat_programs`) & Larian (`bshd_shaders`)
// ============================================================================

pub fn ttdat_programs(data: &[u8], label: &str) -> Result<Vec<ShaderItem>> {
    let mut glslc_ranges = Vec::new();
    let mut found = glslc_shaders(data, label, false, &[], None, Some(&mut glslc_ranges))?;
    let mut range_idx = 0usize;
    let mut previous_stop = 0usize;
    let controls: Vec<usize> = memmem::find_iter(data, &CTL_MAGIC).collect();

    for (i, &c) in controls.iter().enumerate() {
        while range_idx < glslc_ranges.len() && c >= glslc_ranges[range_idx].1 {
            previous_stop = previous_stop.max(glslc_ranges[range_idx].1);
            range_idx += 1;
        }
        let (start, _stop) = glslc_ranges
            .get(range_idx)
            .copied()
            .unwrap_or((data.len(), data.len()));
        if start <= c {
            continue;
        }
        if c + 0x760 > data.len() {
            return Err(PolarError::InvalidInput(format!(
                "{label}: truncated control section @{c:#x}"
            )));
        }
        let cn = le_u32(data, c + 0x20).unwrap_or(0) as usize;
        let kn = le_u32(data, c + 0x704).unwrap_or(0) as usize;
        let ctl = data.get(c..c + cn).unwrap_or(&[]);
        let end = start.min(controls.get(i + 1).copied().unwrap_or(data.len()));
        let mut candidate = adjacent_shader(data, c, previous_stop, end);
        if candidate.is_none() && cn >= 0x760 && c + cn <= data.len() && kn >= 0x80 {
            let mut cands = Vec::new();
            let search = &data[c + cn..end];
            for magic in [&GFX_MAGIC, &CS_MAGIC] {
                for rel_k in memmem::find_iter(search, magic) {
                    let k = c + cn + rel_k;
                    if k + kn > end {
                        continue;
                    }
                    let code = &data[k..k + kn];
                    if let Some(st) = glslc_stage(ctl, code) {
                        if check(st, ctl, code).is_none() {
                            cands.push((k, st, ctl, code));
                        }
                    }
                }
            }
            if cands.len() == 1 {
                candidate = Some(cands[0]);
            }
        }
        let Some((_, st, ctl_s, code_s)) = candidate else {
            return Err(PolarError::InvalidInput(format!(
                "{label} control section @{c:#x}: no unique code area in its program"
            )));
        };
        found.push(ShaderItem {
            where_label: format!("{label}#RAW@{c:#x}"),
            stage: st,
            ctl: ctl_s.to_vec(),
            code: code_s.to_vec(),
        });
    }
    Ok(found)
}

pub fn bshd_shaders(data: &[u8], label: &str) -> Result<Vec<ShaderItem>> {
    let mut out = Vec::new();
    for (stage, program) in lspk::bshd_sections(data, label)? {
        if program.get(..4) != Some(&GLSLC_MAGIC) {
            continue;
        }
        let expected = match stage {
            1 => Some("vs"),
            3 => Some("ps"),
            4 => Some("cs"),
            _ => None,
        };
        let stages = glslc_shaders(&program, label, true, &[], None, None)?;
        if stages.len() != 1 || Some(stages[0].stage) != expected {
            return Err(PolarError::InvalidInput(format!(
                "{label}: BSHD stage {stage} disagrees with its GLSLC program"
            )));
        }
        let s = &stages[0];
        out.push(ShaderItem {
            where_label: format!("{label}#BSHD#var"),
            stage: s.stage,
            ctl: s.ctl.clone(),
            code: s.code.clone(),
        });
    }
    Ok(out)
}

// ============================================================================
// UbiArt IPK (`.ipk` archives, Rayman Legends' `bundle_nn.ipk`)
// ============================================================================

/// One entry of a UbiArt IPK archive's directory.
pub struct IpkEntry {
    /// Path in the archive (`enginedata/shaders/compiled/nx/afterfx.fx.fxb`).
    pub name: String,
    /// Unpacked size in bytes.
    pub unpacked_size: u64,
    /// Stored (zlib stream) size in bytes; 0 means the entry is stored raw at its unpacked size.
    pub stored_size: u64,
    /// Absolute offset of the entry's data in the archive.
    pub offset: u64,
}

/// The directory of a UbiArt IPK archive: a 48-byte big-endian header (the data base at +12, the
/// entry count at +16), then per entry a 36-byte big-endian record {hash, ?, 1, unpacked size,
/// stored size (0 = stored raw), timestamp u64, data offset u64 from the data base} and the
/// directory and file names, each a big-endian u32 length with the bytes. `Ok(None)` when the
/// layout does not validate, so a file that is not an IPK is scanned raw as any other.
pub fn ipk_entries(reader: &dyn ReadAt) -> Result<Option<Vec<IpkEntry>>> {
    let total = reader.len();
    if total < 48 {
        return Ok(None);
    }
    let head = reader.read_range(0, 48)?;
    let data_base = u64::from(be_u32(&head, 12).unwrap_or(0));
    let count = be_u32(&head, 16).unwrap_or(0) as u64;
    // An entry is at least the record and two length words.
    if data_base <= 48 || data_base > total || count == 0 || count > (data_base - 48) / 44 {
        return Ok(None);
    }
    let dir_len = (data_base - 48) as usize;
    if dir_len > (1 << 26) {
        return Ok(None);
    }
    let dir = reader.read_range(48, dir_len)?;
    let mut out = Vec::with_capacity(count as usize);
    let mut p = 0usize;
    for _ in 0..count {
        let Some(st) = dir.get(p..p + 36) else {
            return Ok(None);
        };
        if be_u32(st, 8) != Some(1) {
            return Ok(None);
        }
        let unpacked_size = u64::from(be_u32(st, 12).unwrap_or(0));
        let stored_size = u64::from(be_u32(st, 16).unwrap_or(0));
        let rel_offset = be_u64(st, 28).unwrap_or(0);
        p += 36;
        let mut name = String::new();
        for _ in 0..2 {
            let Some(ln) = be_u32(&dir, p).map(|v| v as usize) else {
                return Ok(None);
            };
            p += 4;
            if ln > 4096 {
                return Ok(None);
            }
            let Some(part) = dir.get(p..p + ln) else {
                return Ok(None);
            };
            let Ok(part) = std::str::from_utf8(part) else {
                return Ok(None);
            };
            if part.bytes().any(|b| b < 0x20 || b == 0x7f) {
                return Ok(None);
            }
            name.push_str(part);
            p += ln;
        }
        let Some(offset) = data_base.checked_add(rel_offset) else {
            return Ok(None);
        };
        let stored_len = if stored_size == 0 {
            unpacked_size
        } else {
            stored_size
        };
        if offset > total || stored_len > total - offset {
            return Ok(None);
        }
        out.push(IpkEntry {
            name,
            unpacked_size,
            stored_size,
            offset,
        });
    }
    Ok(Some(out))
}

/// The `.fxb` effect files of an IPK archive: whole GLSLC outputs, each entry its zlib stream or
/// its stored bytes. The development build (`shaders_dev/`) is a second copy the game does not ask
/// for and is left out.
pub fn ipk_shaders(
    ctx: &ScanContext,
    reader: &dyn ReadAt,
    rel: &str,
    entries: &[IpkEntry],
    out: &mut Shaders,
) -> Result<()> {
    for entry in entries {
        if !entry.name.to_ascii_lowercase().ends_with(".fxb")
            || entry.name.split('/').any(|seg| seg == "shaders_dev")
        {
            continue;
        }
        ctx.cancel.check()?;
        let label = format!("/{rel}/{}", entry.name);
        let stored_len = if entry.stored_size == 0 {
            entry.unpacked_size
        } else {
            entry.stored_size
        };
        let raw = reader
            .read_range(entry.offset, stored_len as usize)
            .map_err(|e| PolarError::InvalidInput(format!("{label}: {e}")))?;
        let data = if entry.stored_size == 0 {
            raw
        } else {
            zlib_decompress(&raw, &label)?
        };
        if data.len() as u64 != entry.unpacked_size {
            return Err(PolarError::InvalidInput(format!(
                "{label}: {} of {} bytes decompressed",
                data.len(),
                entry.unpacked_size
            )));
        }
        out.extend_items(glslc_shaders(&data, &label, true, &[], None, None)?)?;
    }
    Ok(())
}

// ============================================================================
// Bethesda BSA (Skyrim - Shaders.bsa)
// ============================================================================

/// One entry of a Bethesda BSA archive's directory.
pub struct BsaEntry {
    /// Path in the archive (`shadersfx/shaders011.fxp`); BSA folder names use `\` separators,
    /// replaced here with `/`.
    pub name: String,
    /// Stored size in bytes (for a compressed entry, the 4-byte size word and the zlib stream).
    pub size: u64,
    /// Absolute offset of the entry's data in the archive.
    pub offset: u64,
    /// The size word's `0x4000_0000` bit: the data is a u32 unpacked size then a zlib stream.
    pub compressed: bool,
}

/// The directory of a Bethesda BSA archive (version 105, The Elder Scrolls V: Skyrim's
/// `Skyrim - Shaders.bsa`): a 36-byte little-endian header (folder and file counts at +16/+20,
/// the file-name block length at +28), then the 24-byte folder records {hash, file count, area,
/// offset}, then the folder data blocks in their order (a u8 name length and the folder name,
/// then per file a 16-byte {hash, size, offset} record; a size with bit `0x4000_0000` is a
/// compressed entry), then the file-name block (each name NUL-terminated, in file order).
/// `Ok(None)` when the layout does not validate, so a file that is not a BSA is scanned raw as
/// any other.
pub fn bsa_entries(reader: &dyn ReadAt) -> Result<Option<Vec<BsaEntry>>> {
    let total = reader.len();
    if total < 36 {
        return Ok(None);
    }
    let head = reader.read_range(0, 36)?;
    if head.get(..4) != Some(b"BSA\0") || le_u32(&head, 4) != Some(105) {
        return Ok(None);
    }
    let rec_start = le_u32(&head, 8).unwrap_or(0) as u64;
    let folder_count = u64::from(le_u32(&head, 16).unwrap_or(0));
    let file_count = u64::from(le_u32(&head, 20).unwrap_or(0));
    let names_len = u64::from(le_u32(&head, 28).unwrap_or(0));
    if rec_start < 36 || folder_count == 0 || file_count == 0 {
        return Ok(None);
    }
    let records_end = rec_start.saturating_add(folder_count.saturating_mul(24));
    if records_end > total || records_end - rec_start > (1 << 26) {
        return Ok(None);
    }
    let records = reader.read_range(rec_start, (records_end - rec_start) as usize)?;
    let mut pos = records_end;
    let mut staged: Vec<(String, u64, u64, bool)> = Vec::new();
    for f in 0..folder_count as usize {
        let rec = &records[f * 24..f * 24 + 24];
        let count = u64::from(le_u32(rec, 8).unwrap_or(0));
        let Some(name_len) = reader
            .read_range(pos, 1)
            .ok()
            .filter(|b| !b.is_empty())
            .map(|b| b[0] as u64)
        else {
            return Ok(None);
        };
        pos += 1;
        if name_len == 0 || name_len > 4096 || pos.checked_add(name_len).is_none_or(|e| e > total) {
            return Ok(None);
        }
        let raw_name = reader.read_range(pos, name_len as usize)?;
        pos += name_len;
        let Ok(name) = std::str::from_utf8(&raw_name) else {
            return Ok(None);
        };
        let folder = name.trim_end_matches('\0').replace('\\', "/");
        for _ in 0..count {
            let Some(st) = reader.read_range(pos, 16).ok().filter(|b| b.len() == 16) else {
                return Ok(None);
            };
            pos += 16;
            let size_word = le_u32(&st, 8).unwrap_or(0);
            let compressed = size_word & 0x4000_0000 != 0;
            let size = u64::from(size_word & 0x3fff_ffff);
            let offset = u64::from(le_u32(&st, 12).unwrap_or(0));
            if offset > total || size > total - offset {
                return Ok(None);
            }
            staged.push((folder.clone(), size, offset, compressed));
        }
    }
    if staged.len() as u64 != file_count || pos.checked_add(names_len).is_none_or(|e| e > total) {
        return Ok(None);
    }
    let names_raw = reader.read_range(pos, names_len as usize)?;
    let mut names: Vec<String> = names_raw
        .split(|&b| b == 0)
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect();
    if names.last().is_some_and(|n| n.is_empty()) {
        names.pop();
    }
    if names.len() as u64 != file_count || names.iter().any(|n| n.is_empty()) {
        return Ok(None);
    }
    Ok(Some(
        staged
            .into_iter()
            .zip(names)
            .map(|((folder, size, offset, compressed), file)| BsaEntry {
                name: if folder.is_empty() {
                    file
                } else {
                    format!("{folder}/{file}")
                },
                size,
                offset,
                compressed,
            })
            .collect(),
    ))
}

/// The `.fxp` shader packages of a BSA archive: each entry its stored bytes or its zlib stream
/// after the 4-byte unpacked size, scanned for the control-section/code pairs of `fxp_shaders`.
/// Every other member (meshes, textures, sounds) is left unread.
pub fn bsa_shaders(
    ctx: &ScanContext,
    reader: &dyn ReadAt,
    rel: &str,
    entries: &[BsaEntry],
    out: &mut Shaders,
) -> Result<()> {
    for entry in entries {
        if !entry.name.to_ascii_lowercase().ends_with(".fxp") {
            continue;
        }
        ctx.cancel.check()?;
        let label = format!("/{rel}/{}", entry.name);
        let raw = reader
            .read_range(entry.offset, entry.size as usize)
            .map_err(|e| PolarError::InvalidInput(format!("{label}: {e}")))?;
        let data = if entry.compressed {
            if raw.len() < 4 {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: a compressed entry of {} bytes, no size word",
                    raw.len()
                )));
            }
            let unpacked = u64::from(le_u32(&raw, 0).unwrap_or(0));
            let data = zlib_decompress(&raw[4..], &label)?;
            if data.len() as u64 != unpacked {
                return Err(PolarError::InvalidInput(format!(
                    "{label}: {} of {} bytes decompressed",
                    data.len(),
                    unpacked
                )));
            }
            data
        } else {
            raw
        };
        out.extend_items(fxp_shaders(&data, &label))?;
    }
    Ok(())
}
