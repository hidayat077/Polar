//! Cross-build function and global address mapping via masked instruction hashes
//! (port of `dm/tools/nso_fnmap.py`).

use std::collections::BTreeMap;

use polar_core::{PolarError, Result};
use sha2::{Digest, Sha256};

#[inline]
fn read_u32(img: &[u8], off: usize) -> Result<u32> {
    let b: [u8; 4] = img
        .get(off..off + 4)
        .ok_or_else(|| PolarError::InvalidInput(format!("out of bounds u32 at {off:#x}")))?
        .try_into()
        .map_err(|_| PolarError::InvalidInput(format!("out of bounds u32 at {off:#x}")))?;
    Ok(u32::from_le_bytes(b))
}

#[inline]
fn read_i32(img: &[u8], off: usize) -> Result<i32> {
    Ok(read_u32(img, off)? as i32)
}

/// Mask address-dependent immediate bits word-by-word within `[lo, hi)`.
pub fn masked_words(words: &[u32], lo: usize, hi: usize) -> Vec<u32> {
    let mut m = words.to_vec();
    let start = (lo / 4).min(words.len());
    let end = (hi / 4).min(words.len());
    let rules: [(u32, u32, u32); 6] = [
        (0x7C00_0000, 0x1400_0000, 0xFC00_0000), // b / bl
        (0xFF00_0010, 0x5400_0000, 0xFF00_001F), // b.cond
        (0x7E00_0000, 0x3400_0000, 0xFF00_001F), // cbz / cbnz
        (0x7E00_0000, 0x3600_0000, 0xFFF8_001F), // tbz / tbnz
        (0x1F00_0000, 0x1000_0000, 0x9F00_001F), // adr / adrp
        (0x3B00_0000, 0x1800_0000, 0xFF00_001F), // literal ldr
    ];
    for x in &mut m[start..end] {
        for &(msk, val, keep) in &rules {
            if (*x & msk) == val {
                *x &= keep;
            }
        }
    }
    for i in start..end {
        let raw = words[i];
        if (raw & 0x9F00_0000) != 0x9000_0000 {
            continue;
        }
        let rd = raw & 31;
        let limit = (i + 9).min(end);
        for (j, &v) in words.iter().enumerate().take(limit).skip(i + 1) {
            if ((v & 0xFF80_0000) == 0x9100_0000 || (v & 0x3B00_0000) == 0x3900_0000)
                && ((v >> 5) & 31) == rd
            {
                m[j] &= !0x003F_FC00;
                break;
            }
            if (v & 31) == rd
                && (v & 0x9F00_0000) != 0x9000_0000
                && (v & 0x3B00_0000) != 0x3900_0000
            {
                break;
            }
        }
    }
    m
}

/// Parsed memory image with `.eh_frame_hdr` function map and masked hashes.
pub struct FnMapImg {
    pub words: Vec<u32>,
    pub starts: Vec<usize>,
    pub sizes: BTreeMap<usize, usize>,
    pub masked: Vec<u32>,
    pub hashes: BTreeMap<usize, [u8; 32]>,
}

impl FnMapImg {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let nwords = bytes.len() / 4;
        let words: Vec<u32> = bytes[..nwords * 4]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&c| u32::from_le_bytes(c))
            .collect();
        let m0 = read_u32(bytes, 4)? as usize;
        let ehs = (m0 as i64 + i64::from(read_i32(bytes, m0 + 16)?)) as usize;
        if ehs + 12 > bytes.len() {
            return Err(PolarError::InvalidInput(
                "truncated eh_frame_hdr".to_owned(),
            ));
        }
        let (penc, cenc, tenc) = (bytes[ehs + 1], bytes[ehs + 2], bytes[ehs + 3]);
        if (penc, cenc, tenc) != (0x1B, 0x03, 0x3B) {
            return Err(PolarError::InvalidInput(format!(
                "eh_frame_hdr encodings {penc:#x} {cenc:#x} {tenc:#x}"
            )));
        }
        let n = read_u32(bytes, ehs + 8)? as usize;
        let mut sizes: BTreeMap<usize, usize> = BTreeMap::new();
        for i in 0..n {
            let loc = (ehs as i64 + i64::from(read_i32(bytes, ehs + 12 + i * 8)?)) as usize;
            let fde = (ehs as i64 + i64::from(read_i32(bytes, ehs + 16 + i * 8)?)) as usize;
            let pc0 = (fde as i64 + 8 + i64::from(read_i32(bytes, fde + 8)?)) as usize;
            let sz = read_u32(bytes, fde + 12)? as usize;
            if pc0 != loc {
                continue;
            }
            let entry = sizes.entry(loc).or_insert(0);
            *entry = (*entry).max(sz);
        }
        let starts: Vec<usize> = sizes.keys().copied().collect();
        let (lo, hi) = if let Some(&first) = starts.first() {
            let max_end = sizes.iter().map(|(&s, &sz)| s + sz).max().unwrap_or(first);
            (first, max_end)
        } else {
            (0, 0)
        };
        let masked = masked_words(&words, lo, hi);
        let mut hashes = BTreeMap::new();
        for (&s, &sz) in &sizes {
            let mut hasher = Sha256::new();
            let ws = (s / 4).min(masked.len());
            let we = ((s + sz) / 4).min(masked.len());
            for &w in &masked[ws..we] {
                hasher.update(w.to_le_bytes());
            }
            let digest: [u8; 32] = hasher.finalize().into();
            hashes.insert(s, digest);
        }
        Ok(Self {
            words,
            starts,
            sizes,
            masked,
            hashes,
        })
    }

    pub fn func(&self, off: usize) -> Option<usize> {
        let i = self.starts.partition_point(|&s| s <= off);
        if i == 0 {
            return None;
        }
        let s = self.starts[i - 1];
        let sz = *self.sizes.get(&s)?;
        if off < s + sz {
            Some(s)
        } else {
            None
        }
    }

    pub fn u32_at(&self, off: usize) -> Option<u32> {
        self.words.get(off / 4).copied()
    }
}

/// Instruction pairs `(adrp_off, add_or_mem_off)` whose `adrp + add/ldr/str` computes `target`.
pub fn adrp_refs(words: &[u32], target: u64) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let page = target & !0xFFF;
    for (i, &v) in words.iter().enumerate() {
        if (v & 0x9F00_0000) != 0x9000_0000 {
            continue;
        }
        let mut imm = i64::from(((v >> 29) & 3) | (((v >> 5) & 0x7FFFF) << 2));
        if (imm & (1 << 20)) != 0 {
            imm -= 1 << 21;
        }
        let p = (((i * 4) as i64 & !0xFFF) + (imm << 12)) as u64;
        if p != page {
            continue;
        }
        let rd = v & 31;
        let lim = (i + 9).min(words.len());
        for (j, &u) in words.iter().enumerate().take(lim).skip(i + 1) {
            if ((u >> 5) & 31) != rd {
                continue;
            }
            let lo: u64 = if (u & 0xFF80_0000) == 0x9100_0000 {
                u64::from((u >> 10) & 0xFFF)
            } else if (u & 0x3B00_0000) == 0x3900_0000 {
                let shift = if (u & 0x0480_0000) == 0x0480_0000 {
                    4
                } else {
                    u >> 30
                };
                u64::from((u >> 10) & 0xFFF) << shift
            } else {
                continue;
            };
            if page + lo == target {
                out.push((i * 4, j * 4));
            }
            break;
        }
    }
    out
}

/// Compute the target address of an `(adrp_off, second_off)` pair.
pub fn pair_addr(words: &[u32], a: usize, b: usize) -> Option<u64> {
    let v = *words.get(a / 4)?;
    let u = *words.get(b / 4)?;
    let mut imm = i64::from(((v >> 29) & 3) | (((v >> 5) & 0x7FFFF) << 2));
    if (imm & (1 << 20)) != 0 {
        imm -= 1 << 21;
    }
    let mut lo = u64::from((u >> 10) & 0xFFF);
    if (u & 0x3B00_0000) == 0x3900_0000 {
        let shift = if (u & 0x0480_0000) == 0x0480_0000 {
            4
        } else {
            u >> 30
        };
        lo <<= shift;
    }
    Some((((a as i64 & !0xFFF) + (imm << 12)) as u64).wrapping_add(lo))
}
