//! PhyreEngine `kit!` archive index and LZ4X decompressor (port of `dm/gfx/tools/kit.py`).

use polar_core::{PolarError, Result};

/// One entry in a PhyreEngine `kit!` index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KitEntry {
    pub flags: u32,
    pub part: u16,
    pub offset: u64,
    pub stored_size: usize,
    pub size: usize,
}

/// Parse all entries from a `kit!` index file buffer.
pub fn entries(data: &[u8]) -> Result<Vec<KitEntry>> {
    if data.len() < 37 || &data[..4] != b"kit!" {
        return Err(PolarError::InvalidInput("not a kit! index".to_owned()));
    }
    let info_off = u64::from_le_bytes([
        data[16], data[17], data[18], data[19], data[20], data[21], data[22], data[23],
    ]) as usize;
    let count = u32::from_le_bytes([data[24], data[25], data[26], data[27]]) as usize;
    let base = 37usize
        .checked_add(info_off)
        .ok_or_else(|| PolarError::InvalidInput("kit index offset overflow".to_owned()))?;
    let end = count
        .checked_mul(56)
        .and_then(|n| base.checked_add(n))
        .ok_or_else(|| PolarError::InvalidInput("kit entry table overflow".to_owned()))?;
    if end > data.len() {
        return Err(PolarError::InvalidInput(format!(
            "kit entry table at +{info_off:#x} with {count} entries runs past the {}-byte index",
            data.len()
        )));
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let o = base + i * 56;
        let flags = u32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
        let part = u16::from_le_bytes([data[o + 4], data[o + 5]]);
        let off_lo = u64::from(u32::from_le_bytes([
            data[o + 6],
            data[o + 7],
            data[o + 8],
            data[o + 9],
        ]));
        let off_hi = u64::from(u16::from_le_bytes([data[o + 10], data[o + 11]]));
        let offset = off_lo | (off_hi << 32);
        let stored_size = u64::from_le_bytes([
            data[o + 12],
            data[o + 13],
            data[o + 14],
            data[o + 15],
            data[o + 16],
            data[o + 17],
            data[o + 18],
            data[o + 19],
        ]) as usize;
        let size = u64::from_le_bytes([
            data[o + 20],
            data[o + 21],
            data[o + 22],
            data[o + 23],
            data[o + 24],
            data[o + 25],
            data[o + 26],
            data[o + 27],
        ]) as usize;
        out.push(KitEntry {
            flags,
            part,
            offset,
            stored_size,
            size,
        });
    }
    Ok(out)
}

/// Decompress one LZ4X stream (blocks of LZ4 with cross-block match offsets).
pub fn decompress(data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < data.len() {
        if i + 4 > data.len() {
            return Err(PolarError::InvalidInput(
                "lz4x block size runs past the data".to_owned(),
            ));
        }
        let bsize = u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]) as usize;
        i += 4;
        let end = i
            .checked_add(bsize)
            .ok_or_else(|| PolarError::InvalidInput("lz4x block size overflow".to_owned()))?;
        let block = data
            .get(i..end)
            .ok_or_else(|| PolarError::InvalidInput("lz4x block runs past the data".to_owned()))?;
        i = end;
        let mut j = 0usize;
        while j < block.len() {
            let tag = block[j];
            j += 1;
            let mut lit = usize::from(tag >> 4);
            if lit == 15 {
                loop {
                    let c = *block.get(j).ok_or_else(|| {
                        PolarError::InvalidInput(
                            "lz4x literal length runs past the block".to_owned(),
                        )
                    })?;
                    j += 1;
                    lit += usize::from(c);
                    if c < 255 {
                        break;
                    }
                }
            }
            let lit_end = j
                .checked_add(lit)
                .ok_or_else(|| PolarError::InvalidInput("lz4x literal overflow".to_owned()))?;
            let lit_slice = block.get(j..lit_end).ok_or_else(|| {
                PolarError::InvalidInput("lz4x literals run past the block".to_owned())
            })?;
            out.extend_from_slice(lit_slice);
            j = lit_end;
            if j >= block.len() {
                break;
            }
            if j + 2 > block.len() {
                return Err(PolarError::InvalidInput(
                    "lz4x match offset runs past the block".to_owned(),
                ));
            }
            let offset = usize::from(u16::from_le_bytes([block[j], block[j + 1]]));
            j += 2;
            let mut ml = usize::from(tag & 15) + 4;
            if (tag & 15) == 15 {
                loop {
                    let c = *block.get(j).ok_or_else(|| {
                        PolarError::InvalidInput("lz4x match length runs past the block".to_owned())
                    })?;
                    j += 1;
                    ml += usize::from(c);
                    if c < 255 {
                        break;
                    }
                }
            }
            if offset == 0 || offset > out.len() {
                return Err(PolarError::InvalidInput(format!(
                    "lz4x match offset {offset} reaches before the output ({} bytes)",
                    out.len()
                )));
            }
            let start = out.len() - offset;
            for k in 0..ml {
                let b = out[start + (k % offset)];
                out.push(b);
            }
        }
        if j != block.len() {
            return Err(PolarError::InvalidInput(
                "lz4x block not consumed".to_owned(),
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lz4x_cross_block_match() {
        // Block 1: 4 literals "ABCD" (token 0x40)
        // Block 2: 0 literals, match offset 4, match len 6 (token 0x02, offset 4 -> "ABCDAB")
        let mut stream = Vec::new();
        stream.extend_from_slice(&5u32.to_le_bytes());
        stream.push(0x40);
        stream.extend_from_slice(b"ABCD");
        stream.extend_from_slice(&3u32.to_le_bytes());
        stream.push(0x02);
        stream.extend_from_slice(&4u16.to_le_bytes());
        assert_eq!(decompress(&stream).unwrap(), b"ABCDABCDAB");
    }
}
