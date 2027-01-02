//! SDK-wide function patches (`dm/tools/sdk_patches.py` port).
//!
//! Covers Nintendo SDK module builds whose `CUTS` are keyed by build ID and
//! structural `MATCH_CUTS['sdk']` rules applied to every game's `sdk` without
//! registered `CUTS`.

use std::collections::BTreeSet;

use crate::match_ir::{Cut, MatchError, MatchImage};

pub const NODE_AREA_NAME: &str = "AddressRegionManager node area 1 GB \u{2192} 62 MB";
pub const ALIGNMENT_NAME: &str =
    "AllocateAddressRegion: regions of 4 MB and more aligned to 2 MB, as SDK 20";
pub const PLACEMENT_NAME: &str =
    "AllocateAddressRegion: the lowest hole that fits, with no guard between regions";
pub const OLD_VAMM_NAME: &str =
    "Older VammManager: 64 MB node area and 32 MB large-region alignment";

const NODE_MOV: u32 = 0x52a7_fc00;
const NODE_ORR: u32 = 0x320b_23e0;
const NODE_NEW: u32 = 0x52a0_7c00; // 0x3e00000 (62 MB)
const C32M: [u32; 2] = [0x52a0_4000, 0x3207_03e0]; // 0x2000000
const C1G: [u32; 2] = [0x52a8_0000, 0x3202_03e0]; // 0x40000000
const C4M: [u32; 2] = [0x52a0_0800, 0x320a_03e0]; // 0x400000
const ALIGN_NEW: u32 = 0x52a0_0400; // 0x200000
const OLD_NODE_NEW: u32 = 0x52a0_8000; // 0x4000000 (64 MB)
const OLD_ALIGN_NEW: u32 = 0x52a0_4000; // 0x2000000 (32 MB)

const PLACE_LOOP: &[u8] = &[
    0xeb, 0x03, 0x00, 0xaa, 0xe8, 0x03, 0x09, 0xaa, 0x69, 0x01, 0x40, 0xf9, 0x2b, 0x21, 0x00, 0x91,
    0xa9, 0xff, 0xff, 0xb5, 0x49, 0x2d, 0x40, 0xb2, 0xea, 0x03, 0x0a, 0xcb, 0xeb, 0xcf, 0x74, 0xb2,
    0x0d, 0x01, 0x40, 0xf9, 0x4d, 0x02, 0x00, 0xb4, 0xec, 0x03, 0x0d, 0xaa, 0xad, 0x05, 0x40, 0xf9,
    0xcd, 0xff, 0xff, 0xb5, 0x8d, 0x39, 0x42, 0xa9, 0x08, 0x11, 0x40, 0xf9, 0xcd, 0x01, 0x0d, 0x8b,
    0x08, 0x05, 0x40, 0xd1, 0x6e, 0x01, 0x0d, 0xcb, 0x2d, 0x01, 0x0d, 0x8b, 0xce, 0x01, 0x08, 0x8b,
    0xad, 0x01, 0x0a, 0x8a, 0xdf, 0x01, 0x14, 0xeb, 0xae, 0x01, 0x14, 0x8b, 0xc2, 0x21, 0x48, 0xfa,
    0xe8, 0x03, 0x0c, 0xaa, 0xe8, 0xfd, 0xff, 0x54, 0x13, 0x00, 0x00, 0x14, 0x0c, 0x09, 0x40, 0xf9,
    0x8c, 0x01, 0x00, 0xb4, 0x8d, 0x05, 0x40, 0xf9, 0xbf, 0x01, 0x08, 0xeb, 0xc0, 0xfd, 0xff, 0x54,
    0xed, 0x03, 0x08, 0xaa, 0x8e, 0x01, 0x40, 0xf9, 0xbf, 0x01, 0x0e, 0xeb, 0x41, 0xfd, 0xff, 0x54,
    0x8e, 0x09, 0x40, 0xf9, 0xed, 0x03, 0x0c, 0xaa, 0xec, 0x03, 0x0e, 0xaa, 0x4e, 0xff, 0xff, 0xb5,
];
const PLACE_EXIT: &[u8] = &[0xe1, 0x03, 0x15, 0xaa, 0xad, 0x52, 0x02, 0xa9];

const PLACE_CUTS: &[(usize, &str, &str, &str)] = &[
    (
        0x0c,
        "2b210091",
        "eb0309aa",
        "AllocateAddressRegion: start at the lowest region, add x11,x9,#8 \u{2192} mov x11,x9",
    ),
    (
        0x14,
        "492d40b2",
        "490500d1",
        "AllocateAddressRegion: no 4 KB guard before a region, orr x9,x10,#0xfff \u{2192} sub x9,x10,#1",
    ),
    (
        0x1c,
        "ebcf74b2",
        "0b0080d2",
        "AllocateAddressRegion: no guard in the size of a hole, mov x11,#-0x1000 \u{2192} mov x11,#0",
    ),
    (
        0x20,
        "0d0140f9",
        "0d0540f9",
        "AllocateAddressRegion: the next region, not the one before, ldr x13,[x8] \u{2192} ldr x13,[x8,#8]",
    ),
    (
        0x2c,
        "ad0540f9",
        "ad0140f9",
        "AllocateAddressRegion: its leftmost child, ldr x13,[x13,#8] \u{2192} ldr x13,[x13]",
    ),
    (
        0x34,
        "8d3942a9",
        "0d3942a9",
        "AllocateAddressRegion: the hole starts after this region, ldp x13,x14,[x12,#0x20] \u{2192} ldp x13,x14,[x8,#0x20]",
    ),
    (
        0x38,
        "081140f9",
        "881140f9",
        "AllocateAddressRegion: and ends at the next one, ldr x8,[x8,#0x20] \u{2192} ldr x8,[x12,#0x20]",
    ),
    (
        0x40,
        "080540d1",
        "1f2003d5",
        "AllocateAddressRegion: no 4 KB guard after a region, sub x8,x8,#0x1000 \u{2192} nop",
    ),
    (
        0x74,
        "8d0540f9",
        "8d0140f9",
        "AllocateAddressRegion: climb from a left child, ldr x13,[x12,#8] \u{2192} ldr x13,[x12]",
    ),
    (
        0x84,
        "8e0140f9",
        "8e0540f9",
        "AllocateAddressRegion: climb past right children, ldr x14,[x12] \u{2192} ldr x14,[x12,#8]",
    ),
];

/// Outcome of attempting one SDK-wide match rule.
#[derive(Debug, Clone)]
pub struct SdkMatchOutcome {
    pub name: String,
    pub offsets: Vec<usize>,
    pub detail: String,
    pub alias_only: bool,
}

/// Registered build-ID-keyed `CUTS` from `dm/tools/sdk_patches.py`.
pub fn registered_cuts(build_id: &str) -> Option<Vec<Cut>> {
    match build_id {
        // Outlast: Bundle of Terror 1.0.1, SDK 4.4.1
        "9f834fc45b7849a9472b28f7167698f1" => Some(vec![Cut {
            offset: 0x81d14,
            old_hex: "fedeffe7".to_owned(),
            new_hex: "c0035fd6".to_owned(),
            reason: "SDK alignment assert trap \u{2192} ret (workaround, open)".to_owned(),
        }]),
        _ => None,
    }
}

type RelCut = (usize, String, String, String);
type FnRelCuts = (usize, Vec<RelCut>);
type SdkRule = (
    &'static str,
    bool,
    fn(&MatchImage<'_>) -> Result<Vec<Cut>, MatchError>,
);

/// Apply all SDK-wide `MATCH_CUTS` for module `name` (currently `'sdk'`).
/// Returns `(cuts, outcomes)` in exact registration order matching `sdk_patches.py`.
pub fn resolve_sdk_match_cuts(
    module: &MatchImage<'_>,
    name: &str,
) -> (Vec<Cut>, Vec<SdkMatchOutcome>) {
    if name != "sdk" {
        return (Vec::new(), Vec::new());
    }
    let mut all_cuts = Vec::new();
    let mut outcomes = Vec::new();
    let mut touched: BTreeSet<usize> = BTreeSet::new();

    let rules: [SdkRule; 4] = [
        (OLD_VAMM_NAME, false, |m| {
            let pairs = locate_old_vamm(m)?;
            Ok(flatten_pairs(pairs))
        }),
        (NODE_AREA_NAME, false, |m| {
            let (base, rels) = locate_node_area(m)?;
            Ok(apply_base(base, rels))
        }),
        (ALIGNMENT_NAME, false, |m| {
            let (base, rels) = locate_allocate_alignment(m)?;
            Ok(apply_base(base, rels))
        }),
        (PLACEMENT_NAME, true, |m| {
            let (base, rels) = locate_placement(m)?;
            Ok(apply_base(base, rels))
        }),
    ];

    for (rule_name, alias_only, loc) in rules {
        match loc(module) {
            Ok(cuts) => {
                // Verify original bytes and no overlap with earlier cuts.
                let mut valid = true;
                let mut err_msg = String::new();
                for c in &cuts {
                    let old_bytes = match decode_hex(&c.old_hex) {
                        Some(b) => b,
                        None => {
                            valid = false;
                            err_msg = format!("bad hex in {rule_name}");
                            break;
                        }
                    };
                    if module.image.get(c.offset..c.offset + old_bytes.len())
                        != Some(old_bytes.as_slice())
                    {
                        valid = false;
                        err_msg = format!("bytes mismatch at {:#x}", c.offset);
                        break;
                    }
                    if (c.offset..c.offset + old_bytes.len()).any(|o| touched.contains(&o)) {
                        valid = false;
                        err_msg = format!("overlaps earlier rule at {:#x}", c.offset);
                        break;
                    }
                }
                if !valid {
                    outcomes.push(SdkMatchOutcome {
                        name: rule_name.to_owned(),
                        offsets: Vec::new(),
                        detail: err_msg,
                        alias_only,
                    });
                    continue;
                }
                let offs: Vec<usize> = cuts.iter().map(|c| c.offset).collect();
                for c in &cuts {
                    let n = c.old_hex.len() / 2;
                    for o in c.offset..c.offset + n {
                        touched.insert(o);
                    }
                }
                all_cuts.extend(cuts);
                outcomes.push(SdkMatchOutcome {
                    name: rule_name.to_owned(),
                    offsets: offs,
                    detail: if alias_only {
                        "alias_only".to_owned()
                    } else {
                        "matched".to_owned()
                    },
                    alias_only,
                });
            }
            Err(e) => {
                outcomes.push(SdkMatchOutcome {
                    name: rule_name.to_owned(),
                    offsets: Vec::new(),
                    detail: e.0,
                    alias_only,
                });
            }
        }
    }

    (all_cuts, outcomes)
}

fn le_hex(word: u32) -> String {
    let b = word.to_le_bytes();
    format!("{:02x}{:02x}{:02x}{:02x}", b[0], b[1], b[2], b[3])
}

fn mov_asm(word: u32, value: u32) -> String {
    let rd = word & 31;
    if (word >> 24) == 0x32 {
        format!("orr w{rd},wzr,#{value:#x}")
    } else {
        format!("mov w{rd},#{value:#x}")
    }
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    if (s.len() & 1) != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let hi = (b[i] as char).to_digit(16)?;
        let lo = (b[i + 1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
        i += 2;
    }
    Some(out)
}

fn apply_base(base: usize, rels: Vec<RelCut>) -> Vec<Cut> {
    rels.into_iter()
        .map(|(off, old_hex, new_hex, reason)| Cut {
            offset: base + off,
            old_hex,
            new_hex,
            reason,
        })
        .collect()
}

fn flatten_pairs(pairs: Vec<FnRelCuts>) -> Vec<Cut> {
    let mut out = Vec::new();
    for (base, rels) in pairs {
        out.extend(apply_base(base, rels));
    }
    out
}

fn direct_callees(words: &[u32], s: usize, e: usize) -> BTreeSet<usize> {
    let mut out = BTreeSet::new();
    for (i, &w) in words
        .iter()
        .enumerate()
        .take((e / 4).min(words.len()))
        .skip(s / 4)
    {
        if (w & 0x7c00_0000) == 0x1400_0000 {
            let imm = (w & 0x03ff_ffff) as i64;
            let delta = if (imm & (1 << 25)) != 0 {
                (imm - (1 << 26)) * 4
            } else {
                imm * 4
            };
            let tgt = (i as i64) * 4 + delta;
            if tgt >= 0 {
                let tu = tgt as usize;
                if !(s <= tu && tu < e) {
                    out.insert(tu);
                }
            }
        }
    }
    out
}

fn node_constructors(module: &MatchImage<'_>, old: bool) -> Vec<(usize, usize, usize)> {
    let constants: [u32; 2] = if old { C1G } else { [NODE_MOV, NODE_ORR] };
    let img = module.image;
    let w_at = |i: usize| {
        let o = i * 4;
        u32::from_le_bytes([img[o], img[o + 1], img[o + 2], img[o + 3]])
    };
    let n_words = module.text_end / 4;
    let mut matches = Vec::new();
    for (&s, &e) in &module.functions {
        if !(160..=512).contains(&(e.saturating_sub(s))) || e > module.text_end {
            continue;
        }
        let si = s / 4;
        let ei = (e / 4).min(n_words);
        let hits: Vec<usize> = (si..ei)
            .filter(|&i| constants.contains(&(w_at(i) & 0xffff_ffe0)))
            .collect();
        if hits.len() != 2 {
            continue;
        }
        let (i0, i1) = (hits[0], hits[1]);
        let rd0 = w_at(i0) & 31;
        let rd1 = w_at(i1) & 31;
        if rd0 == 31 || rd1 == 31 {
            continue;
        }
        let bls: Vec<usize> = ((i0 + 1)..i1)
            .filter(|&i| (w_at(i) & 0xfc00_0000) == 0x9400_0000)
            .collect();
        if bls.is_empty() {
            continue;
        }
        let first_bl = bls[0];
        if !old {
            let has_add_base = ((i0 + 1)..first_bl).any(|i| {
                let w = w_at(i);
                if (w & 0xff20_fc00) != 0x8b00_0000 {
                    return false;
                }
                let rn = (w >> 5) & 31;
                let rm = (w >> 16) & 31;
                (rn == 1 && rm == rd0) || (rn == rd0 && rm == 1)
            });
            let has_stp_1_2 = (si..first_bl).any(|i| w_at(i) == 0xa900_0801);
            let has_limit_store = ((i0 + 1)..first_bl).any(|i| {
                let w = w_at(i);
                (w & 0xffff_ffe0) == 0xf900_1400 || (w & 0xffff_83e0) == 0xa902_8000
            });
            let last_bl = bls[bls.len() - 1];
            let has_occ_store = ((last_bl + 1)..ei).any(|i| {
                let w = w_at(i);
                (w & 0xffff_fc00) == (0xa902_0000 | (rd1 << 10))
                    || (w & 0xffff_fc1f) == (0xf900_1400 | rd1)
            });
            if has_add_base && has_stp_1_2 && has_limit_store && has_occ_store {
                matches.push((s, i0, i1));
                continue;
            }
        }
        if bls.len() < 2 {
            continue;
        }
        let mut this_regs = BTreeSet::from([0u32]);
        let mut base_regs = BTreeSet::from([1u32]);
        for i in si..first_bl {
            let w = w_at(i);
            if (w & 0xffe0_ffe0) == 0xaa00_03e0 {
                let dst = w & 31;
                let src = (w >> 16) & 31;
                if this_regs.contains(&src) {
                    this_regs.insert(dst);
                }
                if base_regs.contains(&src) {
                    base_regs.insert(dst);
                }
            }
        }
        let has_stp_base_size = (si..first_bl).any(|i| {
            let w = w_at(i);
            (w & 0xffff_fc00) == 0xa900_0800
                && base_regs.contains(&(w & 31))
                && this_regs.contains(&((w >> 5) & 31))
        });
        let mut limit_regs = BTreeSet::new();
        for i in (i0 + 1)..first_bl {
            let w = w_at(i);
            if (w & 0xff20_fc00) == 0x8b00_0000 {
                let rn = (w >> 5) & 31;
                let rm = (w >> 16) & 31;
                if (rn == rd0 && base_regs.contains(&rm)) || (rm == rd0 && base_regs.contains(&rn))
                {
                    limit_regs.insert(w & 31);
                }
            }
        }
        let pre_18_regs: BTreeSet<u32> = (si..first_bl)
            .filter_map(|i| {
                let w = w_at(i);
                if (w & 0xffff_fc00) == 0xf801_8c00
                    && base_regs.contains(&(w & 31))
                    && this_regs.contains(&((w >> 5) & 31))
                {
                    Some((w >> 5) & 31)
                } else {
                    None
                }
            })
            .collect();
        let has_limit_store = ((i0 + 1)..first_bl).any(|i| {
            let w = w_at(i);
            ((w & 0xffff_fc00) == 0xf900_1400
                && limit_regs.contains(&(w & 31))
                && this_regs.contains(&((w >> 5) & 31)))
                || ((w & 0xffff_8000) == 0xa902_8000
                    && limit_regs.contains(&(w & 31))
                    && this_regs.contains(&((w >> 5) & 31)))
                || ((w & 0xffff_fc00) == 0xf900_0800
                    && limit_regs.contains(&(w & 31))
                    && pre_18_regs.contains(&((w >> 5) & 31)))
        });
        let has_page_before = (si..first_bl).any(|i| matches!(w_at(i), 0x5282_0001 | 0x3214_03e1));
        let has_unit_heap = ((first_bl + 1)..i1)
            .any(|i| matches!(w_at(i), 0x5282_0001 | 0x3214_03e1))
            && ((first_bl + 1)..i1).any(|i| matches!(w_at(i), 0x5280_0602 | 0x321c_07e2));
        let has_occ_store = ((i1 + 1)..ei).any(|i| {
            let w = w_at(i);
            (w & 0xffff_fc00) == (0xa902_0000 | (rd1 << 10))
                || (w & 0xffff_fc1f) == (0xf900_1400 | rd1)
        });
        let has_sentinel = ((i1 + 1)..ei).any(|i| {
            let w = w_at(i);
            (w & 0xffff_fc00) == 0xa902_7c00 || (w & 0xffff_fc1f) == 0xf900_141f
        });
        if has_stp_base_size
            && !limit_regs.is_empty()
            && has_limit_store
            && has_page_before
            && has_unit_heap
            && has_occ_store
            && has_sentinel
        {
            matches.push((s, i0, i1));
        }
    }
    matches
}

pub fn locate_node_area(module: &MatchImage<'_>) -> Result<FnRelCuts, MatchError> {
    let matches = node_constructors(module, false);
    if matches.len() != 1 {
        return Err(MatchError(format!(
            "{NODE_AREA_NAME}: expected 1 match, got {}",
            matches.len()
        )));
    }
    let (s, i0, i1) = matches[0];
    let w_at = |i: usize| {
        let o = i * 4;
        u32::from_le_bytes([
            module.image[o],
            module.image[o + 1],
            module.image[o + 2],
            module.image[o + 3],
        ])
    };
    let w0 = w_at(i0);
    let w1 = w_at(i1);
    let rd0 = w0 & 31;
    let rd1 = w1 & 31;
    Ok((
        s,
        vec![
            (
                4 * i0 - s,
                le_hex(w0),
                le_hex(NODE_NEW | rd0),
                format!(
                    "AddressRegionManager constructor: node area limit {} \u{2192} mov w{rd0},#0x3e00000",
                    mov_asm(w0, 0x3fe0_0000)
                ),
            ),
            (
                4 * i1 - s,
                le_hex(w1),
                le_hex(NODE_NEW | rd1),
                format!(
                    "AddressRegionManager constructor: length of the node area registered as an occupied region {} \u{2192} mov w{rd1},#0x3e00000",
                    mov_asm(w1, 0x3fe0_0000)
                ),
            ),
        ],
    ))
}

fn find_allocate_alignment(
    module: &MatchImage<'_>,
) -> Result<(usize, usize, usize, usize), MatchError> {
    let img = module.image;
    let w_at = |i: usize| {
        let o = i * 4;
        u32::from_le_bytes([img[o], img[o + 1], img[o + 2], img[o + 3]])
    };
    let n_words = module.text_end / 4;
    let mut matches = Vec::new();
    for (&s, &e) in &module.functions {
        if !(200..=600).contains(&(e.saturating_sub(s))) || e > module.text_end {
            continue;
        }
        let si = s / 4;
        let ei = (e / 4).min(n_words);
        let c32m: Vec<usize> = (si..ei)
            .filter(|&i| C32M.contains(&(w_at(i) & 0xffff_ffe0)))
            .collect();
        let c1g: Vec<usize> = (si..ei)
            .filter(|&i| C1G.contains(&(w_at(i) & 0xffff_ffe0)))
            .collect();
        let c4m: Vec<usize> = (si..ei)
            .filter(|&i| C4M.contains(&(w_at(i) & 0xffff_ffe0)))
            .collect();
        if c32m.len() != 1 || c1g.len() != 1 || c4m.len() != 1 {
            continue;
        }
        let (i32m, i1g, i4m) = (c32m[0], c1g[0], c4m[0]);
        let r32m = w_at(i32m) & 31;
        let r1g = w_at(i1g) & 31;
        let r4m = w_at(i4m) & 31;
        if r32m == 31 || r1g == 31 || r4m == 31 || r32m == r1g || r32m == r4m || r1g == r4m {
            continue;
        }
        let hi_regs: BTreeSet<u32> = (si..ei)
            .filter_map(|i| {
                let w = w_at(i);
                if (w & 0xffff_fc00) == 0xd35e_fc00 {
                    Some((w >> 5) & 31)
                } else {
                    None
                }
            })
            .collect();
        let has_shared_shift = (si..ei).any(|i| {
            let w = w_at(i);
            (w & 0xffff_fc00) == 0xd359_fc00 && hi_regs.contains(&((w >> 5) & 31))
        });
        if !has_shared_shift {
            continue;
        }
        let last_const = i32m.max(i1g).max(i4m);
        let csels: Vec<(usize, u32)> = ((last_const + 1)..ei.min(last_const + 16))
            .filter_map(|i| {
                let cw = w_at(i);
                if (cw & 0xffe0_0c00) == 0x9a80_0000 && matches!((cw >> 12) & 15, 0 | 1) {
                    Some((i, cw))
                } else {
                    None
                }
            })
            .collect();
        let mid_regs: BTreeSet<u32> = csels
            .iter()
            .filter_map(|&(_, cw)| {
                let rn = (cw >> 5) & 31;
                let rm = (cw >> 16) & 31;
                if (rn == r32m && rm == r1g) || (rn == r1g && rm == r32m) {
                    Some(cw & 31)
                } else {
                    None
                }
            })
            .collect();
        let out_regs: Vec<(usize, u32)> = csels
            .iter()
            .filter_map(|&(ci, cw)| {
                let rn = (cw >> 5) & 31;
                let rm = (cw >> 16) & 31;
                if (rn == r4m && mid_regs.contains(&rm)) || (rm == r4m && mid_regs.contains(&rn)) {
                    Some((ci, cw & 31))
                } else {
                    None
                }
            })
            .collect();
        let Some(&(last_csel_i, align_reg)) = out_regs.iter().max() else {
            continue;
        };
        let end_win = ei.min(last_csel_i + 24);
        let has_orr_fff = ((last_csel_i + 1)..end_win).any(|i| {
            let w = w_at(i);
            (w & 0xffff_fc00) == 0xb240_2c00 && ((w >> 5) & 31) == align_reg
        });
        let has_neg = ((last_csel_i + 1)..end_win).any(|i| {
            let w = w_at(i);
            (w & 0xffe0_ffe0) == 0xcb00_03e0 && ((w >> 16) & 31) == align_reg
        });
        if has_orr_fff && has_neg {
            matches.push((s, i32m, i1g, i4m));
        }
    }
    if matches.len() != 1 {
        return Err(MatchError(format!(
            "{ALIGNMENT_NAME}: expected 1 match, got {}",
            matches.len()
        )));
    }
    Ok(matches[0])
}

pub fn locate_allocate_alignment(module: &MatchImage<'_>) -> Result<FnRelCuts, MatchError> {
    let w_at = |i: usize| {
        let o = i * 4;
        u32::from_le_bytes([
            module.image[o],
            module.image[o + 1],
            module.image[o + 2],
            module.image[o + 3],
        ])
    };
    let (start, i32m, i1g, i4m) = find_allocate_alignment(module)?;
    let si = start / 4;
    let (w32m, w1g, w4m) = (w_at(i32m), w_at(i1g), w_at(i4m));
    let (r32m, r1g, r4m) = (w32m & 31, w1g & 31, w4m & 31);
    let cuts = vec![
        (
            4 * (i32m - si),
            le_hex(w32m),
            le_hex(ALIGN_NEW | r32m),
            format!(
                "AllocateAddressRegion: alignment of regions from 32 MB to 1 GB {} \u{2192} mov w{r32m},#0x200000 (2 MB, as SDK 20)",
                mov_asm(w32m, 0x200_0000)
            ),
        ),
        (
            4 * (i1g - si),
            le_hex(w1g),
            le_hex(ALIGN_NEW | r1g),
            format!(
                "AllocateAddressRegion: alignment of regions of 1 GB and more {} \u{2192} mov w{r1g},#0x200000 (2 MB, as SDK 20)",
                mov_asm(w1g, 0x4000_0000)
            ),
        ),
        (
            4 * (i4m - si),
            le_hex(w4m),
            le_hex(ALIGN_NEW | r4m),
            format!(
                "AllocateAddressRegion: alignment of regions from 4 MB to 32 MB {} \u{2192} mov w{r4m},#0x200000 (2 MB, as SDK 20)",
                mov_asm(w4m, 0x40_0000)
            ),
        ),
    ];
    let sites: BTreeSet<usize> = cuts.iter().map(|(off, ..)| start + off).collect();
    if let Ok(pairs) = locate_old_vamm(module) {
        if pairs
            .into_iter()
            .flat_map(|(b, rels)| rels.into_iter().map(move |(o, ..)| b + o))
            .any(|o| sites.contains(&o))
        {
            return Err(MatchError(
                "alignment covered by the older VammManager pair".to_owned(),
            ));
        }
    }
    Ok((start, cuts))
}

pub fn locate_placement(module: &MatchImage<'_>) -> Result<FnRelCuts, MatchError> {
    let img = module.image;
    let mut hits = Vec::new();
    for (&s, &e) in &module.functions {
        if !(200..=600).contains(&(e.saturating_sub(s))) || e > module.text_end {
            continue;
        }
        if let Some(rel) = memchr::memmem::find(&img[s..e], PLACE_LOOP) {
            let at = s + rel;
            if at + 0xc0 <= e && &img[at + 0xb4..at + 0xbc] == PLACE_EXIT {
                let w = u32::from_le_bytes([
                    img[at + 0xbc],
                    img[at + 0xbd],
                    img[at + 0xbe],
                    img[at + 0xbf],
                ]);
                if (w & 0xfc00_0000) == 0x9400_0000 {
                    hits.push((s, at - s));
                }
            }
        }
    }
    if hits.len() != 1 {
        return Err(MatchError(format!(
            "{PLACEMENT_NAME}: expected 1 match, got {}",
            hits.len()
        )));
    }
    let (s, base) = hits[0];
    let cuts = PLACE_CUTS
        .iter()
        .map(|&(off, old, new, why)| (base + off, old.to_owned(), new.to_owned(), why.to_owned()))
        .collect();
    Ok((s, cuts))
}

pub fn locate_old_vamm(module: &MatchImage<'_>) -> Result<Vec<FnRelCuts>, MatchError> {
    let img = module.image;
    let n_words = module.text_end / 4;
    let words: Vec<u32> = (0..n_words)
        .map(|i| {
            let o = i * 4;
            u32::from_le_bytes([img[o], img[o + 1], img[o + 2], img[o + 3]])
        })
        .collect();
    let node_matches = node_constructors(module, true);
    if node_matches.len() != 1 {
        return Err(MatchError(format!(
            "{OLD_VAMM_NAME}: expected 1 node constructor, got {}",
            node_matches.len()
        )));
    }
    let (node_s, i0, i1) = node_matches[0];
    let (align_s, _, i1g, _) = find_allocate_alignment(module)?;
    if node_s == align_s {
        return Err(MatchError(format!(
            "{OLD_VAMM_NAME}: node constructor and allocator resolved to the same function"
        )));
    }
    let c_node = direct_callees(&words, node_s, module.functions[&node_s]);
    let c_align = direct_callees(&words, align_s, module.functions[&align_s]);
    if c_node.is_disjoint(&c_align) {
        return Err(MatchError(format!(
            "{OLD_VAMM_NAME}: constructor and allocator share no common helper callee"
        )));
    }
    let node_si = node_s / 4;
    let align_si = align_s / 4;
    let (w0, w1, w1g) = (words[i0], words[i1], words[i1g]);
    let (rd0, rd1, r1g) = (w0 & 31, w1 & 31, w1g & 31);
    Ok(vec![
        (
            node_s,
            vec![
                (
                    4 * (i0 - node_si),
                    le_hex(w0),
                    le_hex(OLD_NODE_NEW | rd0),
                    "VammManager node area limit: 1 GB to 64 MB".to_owned(),
                ),
                (
                    4 * (i1 - node_si),
                    le_hex(w1),
                    le_hex(OLD_NODE_NEW | rd1),
                    "VammManager occupied node area: 1 GB to 64 MB".to_owned(),
                ),
            ],
        ),
        (
            align_s,
            vec![(
                4 * (i1g - align_si),
                le_hex(w1g),
                le_hex(OLD_ALIGN_NEW | r1g),
                "AllocateAddressRegion: align regions of 1 GB and more to 32 MB".to_owned(),
            )],
        ),
    ])
}
