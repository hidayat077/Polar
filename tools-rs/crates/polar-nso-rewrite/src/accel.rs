//! Pure-Rust absorption of `dm/tools/patchnso_accel.c` (`libpatchnso.so`).
//!
//! Operates directly over `&[u8]` slices with zero heap allocation in hot loops and
//! bit-exact parity with the C99 reference implementation.

/// Kind IDs matching `patchnso_accel.c` (`PNS_KIND_*`) and `patch_nso.py`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum ScanKindTag {
    Svc = 1,
    TpidrR = 2,
    TpidrW = 3,
    TpidrroR = 4,
    Cntpct = 5,
    Cntvct = 6,
    Ctr = 7,
    SpAlign = 8,
}

impl ScanKindTag {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Svc => "svc",
            Self::TpidrR => "tpidr_r",
            Self::TpidrW => "tpidr_w",
            Self::TpidrroR => "tpidrro_r",
            Self::Cntpct => "cntpct",
            Self::Cntvct => "cntvct",
            Self::Ctr => "ctr",
            Self::SpAlign => "sp_align",
        }
    }
}

/// One special instruction found by `scan_ranges`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanKind {
    pub off: u32,
    pub kind: ScanKindTag,
    pub param: u32,
}

/// One backward branch candidate found by `scan_ranges`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpinEdge {
    pub tgt: u32,
    pub src: u32,
}

#[inline]
fn rd32(img: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([img[off], img[off + 1], img[off + 2], img[off + 3]])
}

/// 1. Filter offsets in `[lo, hi)` where any of the four 5-bit register fields equals 18 (`x18`/`w18`).
pub fn x18_filter(img: &[u8], lo: usize, hi: usize) -> Vec<u32> {
    if hi < lo || hi > img.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut o = lo;
    while o + 4 <= hi {
        let w = rd32(img, o);
        if (w & 0x1F) == 18
            || ((w >> 5) & 0x1F) == 18
            || ((w >> 10) & 0x1F) == 18
            || ((w >> 16) & 0x1F) == 18
        {
            out.push(o as u32);
        }
        o += 4;
    }
    out
}

#[inline]
fn is_spin_top(t: u32) -> bool {
    matches!(
        t,
        0x16 | 0x17 | 0x54 | 0x34 | 0x35 | 0xB4 | 0xB5 | 0x36 | 0x37 | 0xB6 | 0xB7
    )
}

/// 2. Single-pass scan over `ranges` for `spin_cand` backward branches and special instruction kinds.
pub fn scan_ranges(
    img: &[u8],
    ranges: &[(usize, usize)],
    spin_win: u32,
) -> Option<(Vec<ScanKind>, Vec<SpinEdge>)> {
    let mut kinds = Vec::new();
    let mut spins = Vec::new();
    let sw = i64::from(spin_win);

    for &(s, e) in ranges {
        if e > img.len() || e < s {
            return None;
        }
        let mut o = s;
        while o < e {
            if o + 4 > img.len() {
                return None;
            }
            let w = rd32(img, o);
            let t = w >> 24;
            if is_spin_top(t) {
                let d: i64 = if t == 0x16 || t == 0x17 {
                    (i64::from(w & 0x03FF_FFFF) - (1i64 << 26)) * 4
                } else if (t & 0x7E) == 0x36 {
                    if (w & 0x0004_0000) != 0 {
                        (i64::from((w >> 5) & 0x3FFF) - (1i64 << 14)) * 4
                    } else {
                        4
                    }
                } else if t == 0x54 {
                    if (w & 0x0080_0000) != 0 && (w & 0x10) == 0 {
                        (i64::from((w >> 5) & 0x7FFFF) - (1i64 << 19)) * 4
                    } else {
                        4
                    }
                } else if (w & 0x0080_0000) != 0 {
                    (i64::from((w >> 5) & 0x7FFFF) - (1i64 << 19)) * 4
                } else {
                    4
                };
                if -sw <= d && d <= 0 {
                    spins.push(SpinEdge {
                        tgt: (o as i64 + d) as u32,
                        src: o as u32,
                    });
                }
            }
            let found = if (w & 0xFFE0_001F) == 0xD400_0001 {
                Some((ScanKindTag::Svc, (w >> 5) & 0xFFFF))
            } else if (w & 0xFFFF_FFE0) == 0xD53B_D040 {
                Some((ScanKindTag::TpidrR, 0))
            } else if (w & 0xFFFF_FFE0) == 0xD51B_D040 {
                Some((ScanKindTag::TpidrW, 0))
            } else if (w & 0xFFFF_FFE0) == 0xD53B_D060 {
                Some((ScanKindTag::TpidrroR, 0))
            } else if (w & 0xFFFF_FFE0) == 0xD53B_E020 {
                Some((ScanKindTag::Cntpct, w & 31))
            } else if (w & 0xFFFF_FFE0) == 0xD53B_E040 {
                Some((ScanKindTag::Cntvct, w & 31))
            } else if (w & 0xFFFF_FFE0) == 0xD53B_0020 {
                Some((ScanKindTag::Ctr, w & 31))
            } else if (w & 0xFFE0_FFFF) == 0xCB20_63FF && ((w >> 16) & 31) != 18 {
                Some((ScanKindTag::SpAlign, (w >> 16) & 31))
            } else {
                None
            };
            if let Some((kind, param)) = found {
                kinds.push(ScanKind {
                    off: o as u32,
                    kind,
                    param,
                });
            }
            o += 4;
        }
    }

    Some((kinds, spins))
}

#[inline]
fn in_data_blocks(t_head: u32, hi: u32, data_blocks: &[(usize, usize)]) -> bool {
    if data_blocks.is_empty() {
        return false;
    }
    let t64 = t_head as usize;
    let lo = data_blocks.partition_point(|&(_, e)| e <= t64);
    lo < data_blocks.len() && data_blocks[lo].0 < (hi as usize) + 4
}

#[inline]
fn spin_is_stop(w: u32) -> bool {
    // CAS/CASP (ARMv8.1 LSE) and AdvSIMD st1..st4 structure stores always fail spin_kind().
    if (w & 0x3FA0_7C00) == 0x08A0_7C00
        || (w & 0xBFA0_7C00) == 0x0820_7C00
        || (w & 0xBF40_0000) == 0x0C00_0000
        || (w & 0xBF40_0000) == 0x0D00_0000
    {
        return true;
    }
    let is_stop = (w & 0xFC00_0000) == 0x9400_0000
        || (w & 0xFE00_0000) == 0xD600_0000
        || (w & 0xFF00_0000) == 0xD400_0000
        || (w & 0x3FC0_0000) == 0x3900_0000
        || (w & 0x3FC0_0000) == 0x3D00_0000
        || (w & 0x3FC0_0000) == 0x3D80_0000
        || (w & 0x3FE0_0000) == 0x3800_0000
        || (w & 0x3FE0_0000) == 0x3C00_0000
        || (w & 0x3FE0_0000) == 0x3C80_0000
        || (w & 0x3FE0_0C00) == 0x3820_0800
        || (w & 0x3A40_0000) == 0x2800_0000
        || (w & 0x3F20_0C00) == 0x3820_0000;
    if !is_stop {
        return false;
    }
    if (w & 0xBFC0_0000) == 0xB900_0000 || (w & 0xBFE0_0C00) == 0xB800_0000 {
        if (w & 0x4000_0000) == 0 || (w & 31) == 31 {
            return false;
        }
    } else if (w & 0xBFC0_0000) == 0x3900_0000 || (w & 0xBFE0_0C00) == 0x3800_0000 {
        return false;
    }
    true
}

fn spin_quick_c(img: &[u8], text_end: usize, t_head: u32, hi: u32) -> bool {
    if hi < t_head
        || hi - t_head > 512
        || (hi as usize) + 4 > text_end
        || (hi as usize) + 4 > img.len()
    {
        return true;
    }
    let mut vis = [0u64; 3];
    let mut stk = [0u32; 132];
    let mut sp = 0usize;
    stk[sp] = t_head;
    sp += 1;
    while sp > 0 {
        sp -= 1;
        let a = stk[sp];
        if a < t_head || a > hi || ((a - t_head) & 3) != 0 {
            continue;
        }
        let idx = ((a - t_head) >> 2) as usize;
        let bit = 1u64 << (idx & 63);
        if (vis[idx >> 6] & bit) != 0 {
            continue;
        }
        vis[idx >> 6] |= bit;

        let w = rd32(img, a as usize);
        let t = w >> 24;
        let s0: i64;
        let mut s1: i64 = -1;
        if (0x14..=0x17).contains(&t) {
            s0 = i64::from(a) + ((i64::from(w & 0x03FF_FFFF) ^ 0x0200_0000) - 0x0200_0000) * 4;
        } else if t == 0x54 || (t & 0x7E) == 0x34 {
            s0 = i64::from(a) + ((i64::from((w >> 5) & 0x7FFFF) ^ 0x40000) - 0x40000) * 4;
            s1 = i64::from(a) + 4;
        } else if (t & 0x7E) == 0x36 {
            s0 = i64::from(a) + ((i64::from((w >> 5) & 0x3FFF) ^ 0x2000) - 0x2000) * 4;
            s1 = i64::from(a) + 4;
        } else if spin_is_stop(w) {
            continue;
        } else {
            s0 = i64::from(a) + 4;
        }
        if s0 == i64::from(t_head) || s1 == i64::from(t_head) {
            return true;
        }
        if sp < 130 && s0 >= i64::from(t_head) && s0 <= i64::from(hi) {
            stk[sp] = s0 as u32;
            sp += 1;
        }
        if sp < 130 && s1 >= i64::from(t_head) && s1 <= i64::from(hi) {
            stk[sp] = s1 as u32;
            sp += 1;
        }
    }
    false
}

fn spin_prefix_self_mod(img: &[u8], t_head: u32, hi: u32) -> bool {
    let mut defs = 0u32;
    let mut uses_bd = 0u32;
    let mut a = t_head;
    while a < hi {
        let w = rd32(img, a as usize);
        let t = w >> 24;
        if (0x14..=0x17).contains(&t)
            || t == 0x54
            || (t & 0x7E) == 0x34
            || (t & 0x7E) == 0x36
            || (w & 0xFE00_0000) == 0xD600_0000
            || (w & 0xFC00_0000) == 0x9400_0000
            || (w & 0xFF00_0000) == 0xD400_0000
            || (w & 0x3F00_0000) == 0x0800_0000
        {
            return false;
        }
        let g = w & 0x1F80_0000;
        let rd = w & 31;
        let rn = (w >> 5) & 31;
        let rm = (w >> 16) & 31;
        if g == 0x1100_0000 || g == 0x1200_0000 {
            if rn < 31 {
                uses_bd |= (1u32 << rn) & !defs;
            }
            if rd < 31 {
                defs |= 1u32 << rd;
            }
        } else if (w & 0x1F20_0000) == 0x0B00_0000
            || (w & 0x1F20_0000) == 0x0B20_0000
            || (w & 0x1F00_0000) == 0x0A00_0000
        {
            if rn < 31 {
                uses_bd |= (1u32 << rn) & !defs;
            }
            if rm < 31 {
                uses_bd |= (1u32 << rm) & !defs;
            }
            if rd < 31 {
                defs |= 1u32 << rd;
            }
        } else if g == 0x1280_0000 {
            if ((w >> 29) & 3) == 3 && rd < 31 {
                uses_bd |= (1u32 << rd) & !defs;
            }
            if rd < 31 {
                defs |= 1u32 << rd;
            }
        } else if g == 0x1300_0000 {
            if ((w >> 29) & 3) == 1 && rd < 31 {
                uses_bd |= (1u32 << rd) & !defs;
            }
            if rn < 31 {
                uses_bd |= (1u32 << rn) & !defs;
            }
            if rd < 31 {
                defs |= 1u32 << rd;
            }
        } else if (w & 0x1FE0_0410) == 0x1A40_0000 {
            if rn < 31 {
                uses_bd |= (1u32 << rn) & !defs;
            }
            if (w & 0x800) == 0 && rm < 31 {
                uses_bd |= (1u32 << rm) & !defs;
            }
        } else if (w & 0x1FE0_0000) == 0x1A80_0000 {
            if rn < 31 {
                uses_bd |= (1u32 << rn) & !defs;
            }
            if rm < 31 {
                uses_bd |= (1u32 << rm) & !defs;
            }
            if rd < 31 {
                defs |= 1u32 << rd;
            }
        } else if (w & 0x3B00_0000) == 0x3900_0000 && ((w >> 22) & 3) != 0 && (w & 0x0400_0000) == 0
        {
            if rn < 31 {
                uses_bd |= (1u32 << rn) & !defs;
            }
            if rd < 31 && (w & 0xC0C0_0000) != 0xC080_0000 {
                defs |= 1u32 << rd;
            }
        } else if (w & 0x3B20_0C00) == 0x3820_0800 && ((w >> 22) & 3) != 0 && (w & 0x0400_0000) == 0
        {
            if rn < 31 {
                uses_bd |= (1u32 << rn) & !defs;
            }
            if rm < 31 {
                uses_bd |= (1u32 << rm) & !defs;
            }
            if rd < 31 && (w & 0xC0C0_0000) != 0xC080_0000 {
                defs |= 1u32 << rd;
            }
        } else if (w & 0x3B20_0400) == 0x3800_0400 && ((w >> 22) & 3) != 0 && (w & 0x0400_0000) == 0
        {
            if rn < 31 {
                uses_bd |= (1u32 << rn) & !defs;
                defs |= 1u32 << rn;
            }
            if rd < 31 && (w & 0xC0C0_0000) != 0xC080_0000 {
                defs |= 1u32 << rd;
            }
        } else if (w & 0x3B20_0C00) == 0x3800_0000 && ((w >> 22) & 3) != 0 && (w & 0x0400_0000) == 0
        {
            if rn < 31 {
                uses_bd |= (1u32 << rn) & !defs;
            }
            if rd < 31 && (w & 0xC0C0_0000) != 0xC080_0000 {
                defs |= 1u32 << rd;
            }
        } else if (w & 0x3A40_0000) == 0x2840_0000 && (w & 0x0400_0000) == 0 {
            let rt2 = (w >> 10) & 31;
            if rn < 31 {
                uses_bd |= (1u32 << rn) & !defs;
                let am = (w >> 23) & 3;
                if am == 1 || am == 3 {
                    defs |= 1u32 << rn;
                }
            }
            if rd < 31 {
                defs |= 1u32 << rd;
            }
            if rt2 < 31 {
                defs |= 1u32 << rt2;
            }
        } else if (w & 0xBFC0_0000) == 0xB900_0000
            || (w & 0xBFC0_0000) == 0x3900_0000
            || (w & 0xBFE0_0C00) == 0xB800_0000
            || (w & 0xBFE0_0C00) == 0x3800_0000
        {
            if rn < 31 {
                uses_bd |= (1u32 << rn) & !defs;
            }
            if rd < 31 {
                uses_bd |= (1u32 << rd) & !defs;
            }
        } else {
            return false;
        }
        if (uses_bd & defs) != 0 {
            return true;
        }
        a += 4;
    }
    false
}

const SPIN_BIT_SP: u64 = 1u64 << 31;
const SPIN_BIT_NZCV: u64 = 1u64 << 32;

#[inline]
fn spin_bit_zr(r: u32) -> u64 {
    if r < 31 {
        1u64 << r
    } else {
        0
    }
}

#[inline]
fn spin_bit_sp(r: u32) -> u64 {
    if r < 31 {
        1u64 << r
    } else {
        SPIN_BIT_SP
    }
}

#[inline]
fn spin_decode_rw(w: u32) -> Option<(u64, u64)> {
    let t = w >> 24;
    let rd = w & 31;
    let rn = (w >> 5) & 31;
    let rm = (w >> 16) & 31;
    if w == 0xD503_201F {
        return Some((0, 0));
    }
    if (0x14..=0x17).contains(&t) {
        return Some((0, 0));
    }
    if t == 0x54 && (w & 0x10) == 0 {
        return Some((SPIN_BIT_NZCV, 0));
    }
    if (t & 0x7E) == 0x34 || (t & 0x7E) == 0x36 {
        return Some((spin_bit_zr(rd), 0));
    }
    if (w & 0x1F00_0000) == 0x1000_0000 {
        return Some((0, spin_bit_zr(rd)));
    }
    let g = w & 0x1F80_0000;
    if g == 0x1100_0000 {
        let s = (w >> 29) & 1;
        return Some((
            spin_bit_sp(rn),
            if s != 0 {
                spin_bit_zr(rd) | SPIN_BIT_NZCV
            } else {
                spin_bit_sp(rd)
            },
        ));
    }
    if g == 0x1200_0000 {
        let opc = (w >> 29) & 3;
        return Some((
            spin_bit_zr(rn),
            if opc == 3 {
                spin_bit_zr(rd) | SPIN_BIT_NZCV
            } else {
                spin_bit_sp(rd)
            },
        ));
    }
    if (w & 0x1F20_0000) == 0x0B00_0000 && ((w >> 22) & 3) != 3 {
        let s = (w >> 29) & 1;
        return Some((
            spin_bit_zr(rn) | spin_bit_zr(rm),
            spin_bit_zr(rd) | if s != 0 { SPIN_BIT_NZCV } else { 0 },
        ));
    }
    if (w & 0x1F20_0000) == 0x0B20_0000 && ((w >> 22) & 3) != 3 {
        let s = (w >> 29) & 1;
        return Some((
            spin_bit_sp(rn) | spin_bit_zr(rm),
            if s != 0 {
                spin_bit_zr(rd) | SPIN_BIT_NZCV
            } else {
                spin_bit_sp(rd)
            },
        ));
    }
    if (w & 0x1F00_0000) == 0x0A00_0000 {
        let opc = (w >> 29) & 3;
        return Some((
            spin_bit_zr(rn) | spin_bit_zr(rm),
            spin_bit_zr(rd) | if opc == 3 { SPIN_BIT_NZCV } else { 0 },
        ));
    }
    if g == 0x1280_0000 {
        let opc = (w >> 29) & 3;
        if opc == 1 {
            return None;
        }
        return Some((if opc == 3 { spin_bit_zr(rd) } else { 0 }, spin_bit_zr(rd)));
    }
    if g == 0x1300_0000 {
        let opc = (w >> 29) & 3;
        if opc == 3 {
            return None;
        }
        return Some((
            spin_bit_zr(rn) | if opc == 1 { spin_bit_zr(rd) } else { 0 },
            spin_bit_zr(rd),
        ));
    }
    if (w & 0x7FE0_0000) == 0x1B00_0000 {
        let ra = (w >> 10) & 31;
        return Some((
            spin_bit_zr(rn) | spin_bit_zr(rm) | spin_bit_zr(ra),
            spin_bit_zr(rd),
        ));
    }
    if (w & 0xFF20_0000) == 0x9B20_0000 && (((w >> 21) & 7) == 1 || ((w >> 21) & 7) == 5) {
        let ra = (w >> 10) & 31;
        return Some((
            spin_bit_zr(rn) | spin_bit_zr(rm) | spin_bit_zr(ra),
            spin_bit_zr(rd),
        ));
    }
    if matches!(
        w & 0x7FE0_FC00,
        0x1AC0_0800 | 0x1AC0_0C00 | 0x1AC0_2000 | 0x1AC0_2400 | 0x1AC0_2800 | 0x1AC0_2C00
    ) {
        return Some((spin_bit_zr(rn) | spin_bit_zr(rm), spin_bit_zr(rd)));
    }
    if (w & 0x7FE0_0800) == 0x1A80_0000 && ((w >> 12) & 15) < 14 {
        return Some((
            spin_bit_zr(rn) | spin_bit_zr(rm) | SPIN_BIT_NZCV,
            spin_bit_zr(rd),
        ));
    }
    if (w & 0x1FE0_0410) == 0x1A40_0000 && ((w >> 12) & 15) < 14 {
        return Some((
            spin_bit_zr(rn) | if (w & 0x800) != 0 { 0 } else { spin_bit_zr(rm) } | SPIN_BIT_NZCV,
            SPIN_BIT_NZCV,
        ));
    }
    if (w & 0x3B00_0000) == 0x3900_0000
        && ((w >> 22) & 3) != 0
        && (w & 0x0400_0000) == 0
        && (w & 0xC0C0_0000) != 0xC080_0000
    {
        return Some((spin_bit_sp(rn), spin_bit_zr(rd)));
    }
    if (w & 0x3B20_0C00) == 0x3820_0800
        && ((w >> 22) & 3) != 0
        && (w & 0x0400_0000) == 0
        && (w & 0xC0C0_0000) != 0xC080_0000
    {
        return Some((spin_bit_sp(rn) | spin_bit_zr(rm), spin_bit_zr(rd)));
    }
    if (w & 0x3B20_0C00) == 0x3800_0000
        && ((w >> 22) & 3) != 0
        && (w & 0x0400_0000) == 0
        && (w & 0xC0C0_0000) != 0xC080_0000
    {
        return Some((spin_bit_sp(rn), spin_bit_zr(rd)));
    }
    if (w & 0x3B20_0400) == 0x3800_0400
        && ((w >> 22) & 3) != 0
        && (w & 0x0400_0000) == 0
        && (w & 0xC0C0_0000) != 0xC080_0000
    {
        return Some((spin_bit_sp(rn), spin_bit_zr(rd) | spin_bit_sp(rn)));
    }
    if (w & 0x3A40_0000) == 0x2840_0000 && (w & 0x0400_0000) == 0 {
        let am = (w >> 23) & 3;
        let rt2 = (w >> 10) & 31;
        let wb = am == 1 || am == 3;
        return Some((
            spin_bit_sp(rn),
            spin_bit_zr(rd) | spin_bit_zr(rt2) | if wb { spin_bit_sp(rn) } else { 0 },
        ));
    }
    if (w & 0x3F40_0000) == 0x3D40_0000 {
        return Some((spin_bit_sp(rn), 0));
    }
    if (w & 0x3F60_0C00) == 0x3C60_0800 {
        return Some((spin_bit_sp(rn) | spin_bit_zr(rm), 0));
    }
    if (w & 0x3F60_0C00) == 0x3C40_0000 {
        return Some((spin_bit_sp(rn), 0));
    }
    if (w & 0x3F60_0400) == 0x3C40_0400 {
        return Some((spin_bit_sp(rn), spin_bit_sp(rn)));
    }
    if (w & 0x3E40_0000) == 0x2C40_0000 {
        let am = (w >> 23) & 3;
        let wb = am == 1 || am == 3;
        return Some((spin_bit_sp(rn), if wb { spin_bit_sp(rn) } else { 0 }));
    }
    if (w & 0x7FFF_E000) == 0x5AC0_0000 && ((w >> 10) & 31) <= 5 {
        return Some((spin_bit_zr(rn), spin_bit_zr(rd)));
    }
    if (w & 0xBF20_0000) == 0x0E20_0000 {
        return Some((0, 0));
    }
    None
}

#[inline]
fn spin_is_stc(w: u32) -> bool {
    if (w & 0xBFC0_0000) == 0xB900_0000 || (w & 0xBFE0_0C00) == 0xB800_0000 {
        return (w & 0x4000_0000) == 0 || (w & 31) == 31;
    }
    (w & 0xBFC0_0000) == 0x3900_0000 || (w & 0xBFE0_0C00) == 0x3800_0000
}

fn spin_reaches_without(
    n: usize,
    reach: &[u8; 130],
    is_back: &[u8; 130],
    s0: &[i16; 130],
    s1: &[i16; 130],
    blocked: &[u8; 130],
) -> bool {
    let mut vis = [0u8; 130];
    let mut stk = [0usize; 132];
    let mut sp = 0usize;
    if blocked[0] == 0 {
        stk[sp] = 0;
        sp += 1;
    }
    while sp > 0 {
        sp -= 1;
        let i = stk[sp];
        if i >= n || reach[i] == 0 || blocked[i] != 0 || vis[i] != 0 {
            continue;
        }
        vis[i] = 1;
        if is_back[i] != 0 {
            return true;
        }
        if s0[i] >= 0 {
            let k = s0[i] as usize;
            if blocked[k] == 0 && vis[k] == 0 && sp < 130 {
                stk[sp] = k;
                sp += 1;
            }
        }
        if s1[i] >= 0 {
            let k = s1[i] as usize;
            if blocked[k] == 0 && vis[k] == 0 && sp < 130 {
                stk[sp] = k;
                sp += 1;
            }
        }
    }
    false
}

fn spin_cfg_live_defs(img: &[u8], text_end: usize, t_head: u32, hi: u32, touched: &[u32]) -> bool {
    if hi < t_head
        || hi - t_head > 512
        || (hi as usize) + 4 > text_end
        || (hi as usize) + 4 > img.len()
    {
        return false;
    }
    let n = (((hi - t_head) >> 2) + 1) as usize;
    let mut reach = [0u8; 130];
    let mut in_r = [0u8; 130];
    let mut is_back = [0u8; 130];
    let mut is_stc = [0u8; 130];
    let mut s0 = [-1i16; 130];
    let mut s1 = [-1i16; 130];
    let mut uses = [0u64; 130];
    let mut defs = [0u64; 130];
    let mut live = [0u64; 130];

    let mut stk = [0usize; 132];
    let mut sp = 0usize;
    let mut nback = 0usize;
    let mut saw_stc = false;
    stk[sp] = 0;
    sp += 1;

    while sp > 0 {
        sp -= 1;
        let i = stk[sp];
        if reach[i] != 0 {
            continue;
        }
        reach[i] = 1;
        let a = t_head + ((i as u32) << 2);
        if !touched.is_empty() && touched.binary_search(&a).is_ok() {
            return false;
        }
        let w = rd32(img, a as usize);
        if (w & 0x3F00_0000) == 0x0800_0000 {
            return false;
        }
        if spin_is_stop(w) {
            s0[i] = -1;
            s1[i] = -1;
            continue;
        }
        if spin_is_stc(w) {
            is_stc[i] = 1;
            saw_stc = true;
            let nx = if i + 1 < n { (i + 1) as i16 } else { -1 };
            s0[i] = nx;
            s1[i] = -1;
            if nx >= 0 && reach[nx as usize] == 0 && sp < 130 {
                stk[sp] = nx as usize;
                sp += 1;
            }
            continue;
        }
        if i > 0
            && ((w & 0xBFC0_0000) == 0xB940_0000
                || (w & 0xFFC0_0000) == 0x3940_0000
                || (w & 0xFFC0_0000) == 0x7940_0000)
            && (a as usize) + 12 <= text_end
        {
            let w1 = rd32(img, (a + 4) as usize);
            let w2 = rd32(img, (a + 8) as usize);
            if (w1 & 0xFF80_001F) == 0x7100_001F
                && (w2 & 0xFF00_001E) == 0x5400_0000
                && i64::from(a + 8) + ((i64::from((w2 >> 5) & 0x7FFFF) ^ 0x40000) - 0x40000) * 4
                    == i64::from(a)
            {
                return false;
            }
        }
        let t = w >> 24;
        let d0: i64;
        let mut d1: i64 = -1;
        if (0x14..=0x17).contains(&t) {
            d0 = i64::from(a) + ((i64::from(w & 0x03FF_FFFF) ^ 0x0200_0000) - 0x0200_0000) * 4;
        } else if t == 0x54 || (t & 0x7E) == 0x34 {
            d0 = i64::from(a) + ((i64::from((w >> 5) & 0x7FFFF) ^ 0x40000) - 0x40000) * 4;
            d1 = i64::from(a) + 4;
        } else if (t & 0x7E) == 0x36 {
            d0 = i64::from(a) + ((i64::from((w >> 5) & 0x3FFF) ^ 0x2000) - 0x2000) * 4;
            d1 = i64::from(a) + 4;
        } else {
            d0 = i64::from(a) + 4;
        }
        let mut k0 = -1i16;
        let mut k1 = -1i16;
        if d0 == i64::from(t_head) || d1 == i64::from(t_head) {
            is_back[i] = 1;
            nback += 1;
        }
        if d0 >= i64::from(t_head) && d0 <= i64::from(hi) && ((d0 - i64::from(t_head)) & 3) == 0 {
            k0 = ((d0 - i64::from(t_head)) >> 2) as i16;
            if reach[k0 as usize] == 0 && sp < 130 {
                stk[sp] = k0 as usize;
                sp += 1;
            }
        }
        if d1 >= i64::from(t_head) && d1 <= i64::from(hi) && ((d1 - i64::from(t_head)) & 3) == 0 {
            k1 = ((d1 - i64::from(t_head)) >> 2) as i16;
            if reach[k1 as usize] == 0 && sp < 130 {
                stk[sp] = k1 as usize;
                sp += 1;
            }
        }
        s0[i] = k0;
        s1[i] = k1;
    }
    if nback == 0 {
        return false;
    }
    sp = 0;
    for i in 0..n {
        if is_back[i] != 0 {
            in_r[i] = 1;
            stk[sp] = i;
            sp += 1;
        }
    }
    while sp > 0 {
        sp -= 1;
        let cur = stk[sp] as i16;
        for p in 0..n {
            if reach[p] != 0 && in_r[p] == 0 && (s0[p] == cur || s1[p] == cur) {
                in_r[p] = 1;
                if sp < 130 {
                    stk[sp] = p;
                    sp += 1;
                }
            }
        }
    }
    if in_r[0] == 0 {
        return false;
    }
    if saw_stc && spin_reaches_without(n, &reach, &is_back, &s0, &s1, &is_stc) {
        return false;
    }
    let mut all_defs = 0u64;
    for i in 0..n {
        if in_r[i] == 0 {
            continue;
        }
        let w = rd32(img, (t_head + ((i as u32) << 2)) as usize);
        if is_stc[i] != 0 {
            uses[i] = spin_bit_sp((w >> 5) & 31) | spin_bit_zr(w & 31);
            defs[i] = 0;
            live[i] = 0;
            continue;
        }
        let Some((u, d)) = spin_decode_rw(w) else {
            return false;
        };
        uses[i] = u;
        defs[i] = d;
        all_defs |= d;
        live[i] = 0;
    }
    if all_defs == 0 {
        return false;
    }
    if saw_stc {
        let mut vary = [0u8; 130];
        let mut nvary = 0usize;
        for i in 0..n {
            if in_r[i] != 0 && is_stc[i] != 0 && (uses[i] & all_defs) != 0 {
                vary[i] = 1;
                nvary += 1;
            }
        }
        if nvary > 0 {
            return !spin_reaches_without(n, &reach, &is_back, &s0, &s1, &vary);
        }
    }
    let mut more = true;
    while more {
        more = false;
        for i in (0..n).rev() {
            if in_r[i] == 0 {
                continue;
            }
            let mut out = 0u64;
            if s0[i] >= 0 && in_r[s0[i] as usize] != 0 {
                out |= live[s0[i] as usize];
            }
            if s1[i] >= 0 && in_r[s1[i] as usize] != 0 {
                out |= live[s1[i] as usize];
            }
            let nw = uses[i] | (out & !defs[i]);
            if nw != live[i] {
                live[i] = nw;
                more = true;
            }
        }
    }
    (live[0] & all_defs) != 0
}

fn spin_filter_impl(
    img: &[u8],
    text_end: usize,
    heads: &[(u32, u32)],
    data_blocks: &[(usize, usize)],
    touched: Option<&[u32]>,
) -> Vec<bool> {
    let mut keep = Vec::with_capacity(heads.len());
    for &(t_head, hi) in heads {
        if in_data_blocks(t_head, hi, data_blocks) {
            keep.push(false);
            continue;
        }
        if hi == t_head + 12
            && (t_head as usize) + 16 <= text_end
            && (t_head as usize) + 16 <= img.len()
        {
            let w0 = rd32(img, t_head as usize);
            let w1 = rd32(img, (t_head + 4) as usize);
            let w2 = rd32(img, (t_head + 8) as usize);
            let w3 = rd32(img, (t_head + 12) as usize);
            if (w0 & 0xBFFF_7C00) == 0x885F_7C00
                && ((w1 & 0x1F80_0000) == 0x1100_0000 || (w1 & 0x1F20_0000) == 0x0B00_0000)
                && (w2 & 0xBFE0_7C00) == 0x8800_7C00
                && (w3 & 0xFF00_001F) == (0x3500_0000 | ((w2 >> 16) & 31))
                && ((w3 >> 5) & 0x7FFFF) == 0x7FFFD
            {
                keep.push(false);
                continue;
            }
        } else if hi == t_head + 8
            && (t_head as usize) + 12 <= text_end
            && (t_head as usize) + 12 <= img.len()
        {
            let w0 = rd32(img, t_head as usize);
            let w1 = rd32(img, (t_head + 4) as usize);
            let w2 = rd32(img, (t_head + 8) as usize);
            if (w0 & 0x7FFF_7C00) == 0x085F_7C00
                && (w1 & 0x7FE0_7C00) == 0x0800_7C00
                && (w2 & 0xFF00_001F) == (0x3500_0000 | ((w1 >> 16) & 31))
                && ((w2 >> 5) & 0x7FFFF) == 0x7FFFE
            {
                keep.push(false);
                continue;
            }
        }
        if !spin_quick_c(img, text_end, t_head, hi) {
            keep.push(false);
            continue;
        }
        if let Some(touched_slice) = touched {
            if spin_cfg_live_defs(img, text_end, t_head, hi, touched_slice) {
                keep.push(false);
                continue;
            }
        } else if spin_prefix_self_mod(img, t_head, hi) {
            keep.push(false);
            continue;
        }
        keep.push(true);
    }
    keep
}

/// 3a. Fast filter for `spin_cand` heads without CFG live/defs (matches `pns_spin_filter`).
pub fn spin_filter(
    img: &[u8],
    text_end: usize,
    heads: &[(u32, u32)],
    data_blocks: &[(usize, usize)],
) -> Vec<bool> {
    spin_filter_impl(img, text_end, heads, data_blocks, None)
}

/// 3b. Fast filter for `spin_cand` heads with sound CFG `live[T] & defs` rejection
/// (matches `pns_spin_filter_ex`; `touched` must be sorted ascending).
pub fn spin_filter_ex(
    img: &[u8],
    text_end: usize,
    heads: &[(u32, u32)],
    data_blocks: &[(usize, usize)],
    touched: &[u32],
) -> Vec<bool> {
    spin_filter_impl(img, text_end, heads, data_blocks, Some(touched))
}

#[inline]
fn sure_valid_aarch64(w: u32) -> bool {
    if w == 0xD503_201F || w == 0xD65F_03C0 {
        return true;
    }
    let m_fc = w & 0xFC00_0000;
    if m_fc == 0x1400_0000 || m_fc == 0x9400_0000 {
        return true;
    }
    if (w & 0xFF00_0010) == 0x5400_0000 && (w & 0xF) < 14 {
        return true;
    }
    let m_7e = w & 0x7E00_0000;
    if m_7e == 0x3400_0000 || m_7e == 0x3600_0000 {
        return true;
    }
    if (w & 0x1F00_0000) == 0x1000_0000 {
        return true;
    }
    if (w & 0x1F80_0000) == 0x1100_0000 {
        return true;
    }
    if (w & 0x1F20_0000) == 0x0B00_0000
        && ((w >> 22) & 3) != 3
        && (((w >> 31) & 1) != 0 || ((w >> 15) & 1) == 0)
    {
        return true;
    }
    if (w & 0x1F00_0000) == 0x0A00_0000 && (((w >> 31) & 1) != 0 || ((w >> 15) & 1) == 0) {
        return true;
    }
    if matches!(
        w & 0xFFC0_0000,
        0xB940_0000
            | 0xB900_0000
            | 0xF940_0000
            | 0xF900_0000
            | 0x3940_0000
            | 0x3900_0000
            | 0x7940_0000
            | 0x7900_0000
            | 0xB980_0000
            | 0x7980_0000
            | 0x79C0_0000
            | 0x3980_0000
            | 0x39C0_0000
            | 0xBD40_0000
            | 0xBD00_0000
            | 0xFD40_0000
            | 0xFD00_0000
            | 0x3DC0_0000
            | 0x3D80_0000
    ) {
        return true;
    }
    let m_7fec = w & 0x7FE0_0C00;
    if matches!(
        m_7fec,
        0x1A80_0000 | 0x1A80_0400 | 0x5A80_0000 | 0x5A80_0400
    ) && ((w >> 12) & 0xF) < 14
    {
        return true;
    }
    let m_7f8 = w & 0x7F80_0000;
    if matches!(m_7f8, 0x5280_0000 | 0x7280_0000 | 0x1280_0000)
        && (((w >> 31) & 1) != 0 || ((w >> 22) & 1) == 0)
    {
        return true;
    }
    if (w & 0x1F80_0000) == 0x1300_0000 && ((w >> 29) & 3) != 3 {
        let sf = (w >> 31) & 1;
        if ((w >> 22) & 1) == sf
            && (sf != 0 || (((w >> 16) & 0x20) == 0 && ((w >> 10) & 0x20) == 0))
        {
            return true;
        }
    }
    let m_fe4 = w & 0xFE40_0000;
    if matches!(m_fe4, 0xA940_0000 | 0xA900_0000 | 0x2940_0000 | 0x2900_0000) {
        let rt = w & 31;
        let rt2 = (w >> 10) & 31;
        if ((w >> 22) & 1) == 0 || rt != rt2 {
            return true;
        }
    }
    if matches!(
        m_fe4,
        0xA9C0_0000
            | 0xA980_0000
            | 0x29C0_0000
            | 0x2980_0000
            | 0xA8C0_0000
            | 0xA880_0000
            | 0x28C0_0000
            | 0x2880_0000
    ) {
        let rt = w & 31;
        let rt2 = (w >> 10) & 31;
        let rn = (w >> 5) & 31;
        if rt != rn && rt2 != rn && (((w >> 22) & 1) == 0 || rt != rt2) {
            return true;
        }
    }
    let m_br = w & 0xFFFF_FC1F;
    if m_br == 0xD61F_0000 || m_br == 0xD63F_0000 {
        return true;
    }
    match w & 0xFFE0_0C00 {
        0xB840_0000 | 0xB800_0000 | 0xF840_0000 | 0xF800_0000 | 0x3840_0000 | 0x3800_0000
        | 0x7840_0000 | 0x7800_0000 => return true,
        0xB840_0400 | 0xB800_0400 | 0xF840_0400 | 0xF800_0400 | 0x3840_0400 | 0x3800_0400
        | 0xB840_0C00 | 0xB800_0C00 | 0xF840_0C00 | 0xF800_0C00 | 0x3840_0C00 | 0x3800_0C00 => {
            return (w & 31) != ((w >> 5) & 31);
        }
        _ => {}
    }
    matches!(
        w & 0xBFE0_4C00,
        0xB860_4800
            | 0xF860_4800
            | 0x3860_4800
            | 0x7860_4800
            | 0xB820_4800
            | 0xF820_4800
            | 0x3820_4800
            | 0x7820_4800
    )
}

/// Count words in `[s, e)` that are unconditionally valid AArch64 instructions, stopping
/// early once `valid >= target` (if `target > 0`). Matches `pns_count_sure_valid`.
pub fn count_sure_valid(img: &[u8], s: usize, e: usize, target: u64) -> u64 {
    if e < s || e > img.len() {
        return 0;
    }
    let mut valid = 0u64;
    let mut o = s;
    while o + 4 <= e {
        if sure_valid_aarch64(rd32(img, o)) {
            valid += 1;
            if target != 0 && valid >= target {
                return valid;
            }
        }
        o += 4;
    }
    valid
}

/// Result of [`pieces`]: `(cut_word_indices, far_edges)`.
pub type PiecesResult = (Vec<u64>, Vec<(u64, u64)>);

/// Pure-Rust implementation of `pns_pieces(fa, fb)`: returns `(cut_word_indices, far_edges)`.
pub fn pieces(
    img: &[u8],
    fa: usize,
    fb: usize,
    piece_bytes: u32,
    piece_b_bytes: u32,
) -> Option<PiecesResult> {
    if fb < fa || fb > img.len() || piece_bytes == 0 {
        return None;
    }
    let n = (fb - fa) / 4;
    if n == 0 {
        return Some((Vec::new(), Vec::new()));
    }
    let mut cross = vec![0i32; n + 2];
    let mut far = Vec::new();
    let pb = i64::from(piece_b_bytes);

    for i in 0..n {
        let x = rd32(img, fa + i * 4);
        let t = x >> 24;
        let d: i64 = if (t == 0x54 && (x & 0x10) == 0) || (t & 0x7E) == 0x34 {
            let mut v = i64::from((x >> 5) & 0x7FFFF);
            v -= (v & 0x40000) << 1;
            v
        } else if (t & 0x7E) == 0x36 {
            let mut v = i64::from((x >> 5) & 0x3FFF);
            v -= (v & 0x2000) << 1;
            v
        } else if (t & 0x7C) == 0x14 {
            let mut v = i64::from(x & 0x03FF_FFFF);
            v -= (v & 0x0200_0000) << 1;
            if (t & 0x80) != 0 || 4 * v.abs() > pb {
                let site = (fa + 4 * i) as u64;
                let tgt = (fa as i64 + 4 * (i as i64 + v)) as u64;
                far.push((site, tgt));
                continue;
            }
            v
        } else {
            continue;
        };
        let a = i as i64;
        let b = a + d;
        let lo = a.min(b).max(-1);
        let hi = a.max(b).min(n as i64);
        cross[(lo + 1) as usize] += 1;
        cross[(hi + 1) as usize] -= 1;
    }

    let mut cand = Vec::new();
    let mut c = 0i64;
    let mut prev = 0u32;
    for (k, &delta) in cross.iter().enumerate().take(n) {
        c += i64::from(delta);
        if k > 0
            && c == 0
            && ((prev & 0xFFFF_FC1F) == 0xD65F_0000
                || (prev & 0xFFFF_FC1F) == 0xD61F_0000
                || (prev >> 26) == 0x05)
        {
            cand.push(k as u64);
        }
        prev = rd32(img, fa + k * 4);
    }

    let step = u64::from(piece_bytes / 4);
    let mut cuts = Vec::new();
    let mut s = 0u64;
    while s + step < n as u64 {
        let target = s + step;
        let lo = cand.partition_point(|&v| v <= target);
        let j = if lo > 0 && cand[lo - 1] > s {
            lo - 1
        } else {
            lo
        };
        if j >= cand.len() {
            break;
        }
        s = cand[j];
        cuts.push(s);
    }

    Some((cuts, far))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    #[test]
    fn accel_x18_and_scan_ranges() {
        let img = pack(&[
            0xD503_201F, // 0x00: nop
            0xAA12_03E0, // 0x04: mov x0, x18
            0xD400_0021, // 0x08: svc #1
            0xD53B_D048, // 0x0c: mrs x8, tpidr_el0
            0xD51B_D048, // 0x10: msr tpidr_el0, x8
            0xD53B_D069, // 0x14: mrs x9, tpidrro_el0
            0xD53B_E02A, // 0x18: mrs x10, cntpct_el0
            0xD53B_E04B, // 0x1c: mrs x11, cntvct_el0
            0xD53B_002C, // 0x20: mrs x12, ctr_el0
            0xCB20_63FF, // 0x24: sub sp, sp, x0
            0xCB32_63FF, // 0x28: sub sp, sp, x18
            0x35FF_FFE8, // 0x2c: cbnz w8, -4 (0x28)
        ]);
        assert_eq!(x18_filter(&img, 0, img.len()), vec![0x04, 0x28]);
        let (kinds, spins) =
            scan_ranges(&img, &[(0, img.len())], 512).unwrap_or_else(|| unreachable!());
        assert_eq!(kinds.len(), 8);
        assert_eq!(
            spins,
            vec![SpinEdge {
                tgt: 0x28,
                src: 0x2c
            }]
        );
    }

    #[test]
    fn accel_spin_filter_and_ex() {
        let img = pack(&[
            0xB940_0008,
            0x7100_011F,
            0x54FF_FFC0, // 0x00..0x08: real spin
            0x9100_0421,
            0xEB02_003F,
            0x54FF_FFC1, // 0x0c..0x14: counted loop
            0x9100_0421,
            0xEB02_003F,
            0x54FF_FFC1, // 0x18..0x20: counted loop in touched
            0x88A0_7C41,
            0x35FF_FFE0, // 0x24..0x28: CAS loop
            0x4C00_8000,
            0x35FF_FFE1, // 0x2c..0x30: AdvSIMD st2
            0xF980_0000,
            0xF100_001F,
            0x54FF_FFC0, // 0x34..0x3c: prfm loop
            0xF940_03E0,
            0xD100_43FF,
            0xF100_001F,
            0x54FF_FFA1, // 0x40..0x4c: sp-mod
        ]);
        let heads = [
            (0x00, 0x08),
            (0x0c, 0x14),
            (0x18, 0x20),
            (0x24, 0x28),
            (0x2c, 0x30),
            (0x34, 0x3c),
            (0x40, 0x4c),
        ];
        let keep = spin_filter_ex(&img, img.len(), &heads, &[], &[0x18]);
        assert_eq!(keep, vec![true, false, true, false, false, true, false]);
    }

    #[test]
    fn accel_count_sure_valid_and_pieces() {
        let img = pack(&[
            0xD503_201F,
            0xD65F_03C0,
            0xB940_0008,
            0x9100_0421,
            0x0000_0000,
            0x0000_0000,
        ]);
        assert_eq!(count_sure_valid(&img, 0, img.len(), 0), 4);
        assert_eq!(count_sure_valid(&img, 0, img.len(), 3), 3);

        let img2 = pack(&[
            0xD503_201F,
            0xD65F_03C0,
            0xD503_201F,
            0xD65F_03C0,
            0x9400_0100,
            0xD65F_03C0,
        ]);
        let (cuts, far) = pieces(&img2, 0, img2.len(), 8, 64).unwrap_or_else(|| unreachable!());
        assert_eq!(cuts, vec![2, 4]);
        assert_eq!(far, vec![(0x10, 0x410)]);
    }
}
