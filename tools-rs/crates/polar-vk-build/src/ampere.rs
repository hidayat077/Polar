//! Switch 2 (NVN2 / Ampere sm86) control section helpers
//! (port of `dm/gfx/tools/dmsh_ampere.py`).

pub const CTL_MAGIC: u32 = 0x9876_1234;
pub const CTL_VERSION: u32 = 0xc9;

#[inline]
fn le_u32(d: &[u8], off: usize) -> Option<u32> {
    let s = d.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// True when `ctl` is an NVN2 control section (`magic == 0x98761234`, `version == 0xc9`).
#[inline]
pub fn is_nvn2(ctl: &[u8]) -> bool {
    ctl.len() >= 0x48 && le_u32(ctl, 0) == Some(CTL_MAGIC) && le_u32(ctl, 4) == Some(CTL_VERSION)
}

/// Code area length (`ctl +0x44`).
#[inline]
pub fn code_len(ctl: &[u8]) -> usize {
    le_u32(ctl, 0x44).unwrap_or(0) as usize
}

/// Instruction length including SPH (`ctl +0x38`).
#[inline]
pub fn inst_len(ctl: &[u8]) -> usize {
    le_u32(ctl, 0x38).unwrap_or(0) as usize
}

/// The c1 constant segment at the end of the code area (`ctl +0x40 .. +0x44`).
#[inline]
pub fn c1_segment<'a>(ctl: &[u8], code: &'a [u8]) -> &'a [u8] {
    let a = le_u32(ctl, 0x40).unwrap_or(0) as usize;
    let e = le_u32(ctl, 0x44).unwrap_or(0) as usize;
    if a <= e && e <= code.len() {
        &code[a..e]
    } else {
        &[]
    }
}
