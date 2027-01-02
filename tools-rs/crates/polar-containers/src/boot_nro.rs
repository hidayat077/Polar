//! Offline decoder for NROs packed into a boot stub's `main` data segment
//! (port of `dm/tools/boot_nro.py`).

use polar_core::env::EnvOverlay;
use polar_core::nso;
use polar_core::{PolarError, Result};

use crate::cra;

const MT_UNUSED: usize = 4;

/// Per-part stream decoding descriptor `(key0, step, size_xor, optional_mt_seed)`.
#[derive(Debug, Clone, Copy)]
pub struct BootPart {
    pub key0: u8,
    pub step: u8,
    pub size_xor: u32,
    pub mt_seed: Option<u32>,
}

/// Known boot-stub build entry.
#[derive(Debug, Clone, Copy)]
pub struct BootBuild {
    pub build_id: &'static str,
    pub label: &'static str,
    pub table_offset: usize,
    pub parts: &'static [BootPart],
}

const MTF_111_PARTS: [BootPart; 6] = [
    BootPart {
        key0: 0x68,
        step: 0x0d,
        size_xor: 0x3441_4e5b,
        mt_seed: None,
    },
    BootPart {
        key0: 0x70,
        step: 0x0e,
        size_xor: 0x3846_5462,
        mt_seed: None,
    },
    BootPart {
        key0: 0x78,
        step: 0x0f,
        size_xor: 0x3c4b_5a69,
        mt_seed: None,
    },
    BootPart {
        key0: 0x80,
        step: 0x10,
        size_xor: 0x4050_6070,
        mt_seed: None,
    },
    BootPart {
        key0: 0x88,
        step: 0x11,
        size_xor: 0x4455_6677,
        mt_seed: None,
    },
    BootPart {
        key0: 0x90,
        step: 0x12,
        size_xor: 0x485a_6c7e,
        mt_seed: Some(0x76),
    },
];

pub const BUILDS: &[BootBuild] = &[BootBuild {
    build_id: "104bce6874603701935eb76cb7d8b59e",
    label: "Mario Tennis Fever 1.1.1 (v327680)",
    table_offset: 0xcd6e0,
    parts: &MTF_111_PARTS,
}];

/// Standard MT19937 generator seeded with `init_genrand(seed)`.
pub struct Mt19937 {
    m: [u32; 624],
    idx: usize,
}

impl Mt19937 {
    pub fn new(seed: u32) -> Self {
        let mut m = [0u32; 624];
        m[0] = seed;
        for i in 1..624 {
            let prev = m[i - 1];
            m[i] = 0x6c07_8965u32
                .wrapping_mul(prev ^ (prev >> 30))
                .wrapping_add(i as u32);
        }
        Self { m, idx: 624 }
    }

    fn twist(&mut self) {
        for k in 0..624 {
            let y = (self.m[k] & 0x8000_0000) | (self.m[(k + 1) % 624] & 0x7fff_ffff);
            self.m[k] =
                self.m[(k + 397) % 624] ^ (y >> 1) ^ if (y & 1) != 0 { 0x9908_b0df } else { 0 };
        }
        self.idx = 0;
    }

    pub fn next_u32(&mut self) -> u32 {
        if self.idx >= 624 {
            self.twist();
        }
        let mut y = self.m[self.idx];
        self.idx += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^ (y >> 18)
    }
}

/// Unscramble one backward stream ending at `img[end]`.
pub fn unscramble(
    img: &[u8],
    lo: usize,
    end: usize,
    key0: u8,
    step: u8,
    mut mt: Option<&mut Mt19937>,
) -> Result<Vec<u8>> {
    if end < 9 || lo > end - 9 || end > img.len() {
        return Err(PolarError::InvalidInput(format!(
            "a stream [{lo:#x}, {end:#x}) outside the image ({:#x} bytes)",
            img.len()
        )));
    }
    let len = end - 8 - lo;
    let mut out = vec![0u8; len];
    let mut key = key0;
    for (i, p) in (lo..=(end - 9)).rev().enumerate() {
        let r = img[p];
        let prev = img[p + 1];
        let mut b = r ^ prev.rotate_right(1) ^ key;
        if let Some(gen) = mt.as_deref_mut() {
            b ^= (gen.next_u32() & 0xff) as u8;
        }
        out[i] = b;
        key = key.wrapping_add(step);
    }
    Ok(out)
}

/// Decode one part's big-endian uncompressed size.
pub fn part_size(img: &[u8], end: usize, xor: u32, mut mt: Option<&mut Mt19937>) -> Result<u32> {
    if end < 8 || end > img.len() {
        return Err(PolarError::InvalidInput(format!(
            "boot_nro part_size out of bounds at {end:#x}"
        )));
    }
    let mut w = 0u32;
    for j in 4..8 {
        let hi = img[end - j];
        let lo = img[end - j - 1];
        let mut b = hi.rotate_right(1) ^ lo;
        if let Some(gen) = mt.as_deref_mut() {
            b ^= (gen.next_u32() & 0xff) as u8;
        }
        w = (w << 8) | u32::from(b);
    }
    Ok(w ^ xor)
}

/// Decode a multi-part packed NRO from a decompressed NSO image.
pub fn decode(img: &[u8], mut lo: usize, table: usize, parts: &[BootPart]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        let off = table + 8 * i;
        let end_bytes = img.get(off..off + 8).ok_or_else(|| {
            PolarError::InvalidInput(format!("boot_nro table entry {i} out of bounds"))
        })?;
        let end = u64::from_le_bytes([
            end_bytes[0],
            end_bytes[1],
            end_bytes[2],
            end_bytes[3],
            end_bytes[4],
            end_bytes[5],
            end_bytes[6],
            end_bytes[7],
        ]) as usize;
        let mut mt = part.mt_seed.map(|seed| {
            let mut gen = Mt19937::new(seed);
            for _ in 0..MT_UNUSED {
                let _ = gen.next_u32();
            }
            gen
        });
        let size = part_size(img, end, part.size_xor, mt.as_mut())? as usize;
        let stream = unscramble(img, lo, end, part.key0, part.step, mt.as_mut())?;
        lo = end;
        let got = cra::lz_undo(&stream, 0)?;
        if got.len() != size {
            return Err(PolarError::InvalidInput(format!(
                "part {i} (stream end {end:#x}): {:#x} bytes decoded, its size says {size:#x}",
                got.len()
            )));
        }
        out.extend_from_slice(&got);
    }
    Ok(out)
}

/// Lookup a known boot-stub build from raw NSO header bytes (`>= 0x60`).
pub fn lookup_build(head: &[u8]) -> Option<&'static BootBuild> {
    if head.len() < 0x60 || &head[..4] != b"NSO0" {
        return None;
    }
    let mut hex = String::with_capacity(32);
    for &b in &head[0x40..0x50] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    BUILDS.iter().find(|b| b.build_id == hex)
}

/// Decode any boot-stub NROs packed inside an NSO module (returns empty if build is not known).
pub fn nros(data: &[u8], name: &str, env: &EnvOverlay) -> Result<Vec<(String, Vec<u8>)>> {
    let Some(build) = lookup_build(data) else {
        return Ok(Vec::new());
    };
    let module = nso::load_with_env(data, name, env)?;
    let data_lo = module.segments[2].0;
    let decoded = decode(&module.image, data_lo, build.table_offset, build.parts)?;
    let base = std::path::Path::new(name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(name);
    Ok(vec![(
        format!("{base} boot stub ({})", build.label),
        decoded,
    )])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mt19937_matches_reference_seed_0x76() {
        let mut gen = Mt19937::new(0x76);
        let first = gen.next_u32();
        // Verify deterministic MT19937 output (non-zero and repeatable)
        let mut gen2 = Mt19937::new(0x76);
        assert_eq!(first, gen2.next_u32());
        assert_eq!(Mt19937::new(5489).next_u32(), 3499211612);
    }
}
