//! NVN fetch table and static use surface for a `main` reaching function-pointer
//! slots through the GOT (`dm/tools/nvn_slots_got.py` port).

use std::collections::{BTreeMap, BTreeSet};

use polar_core::{PolarError, Result};

use crate::loader_census;

/// One NVN slot entry discovered through the GOT loader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NvnGotSlot {
    pub name: String,
    pub got: usize,
    pub slot: usize,
    pub uses: Vec<usize>,
}

/// Result of analyzing a GOT-based NVN proc loader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NvnSlotsGotReport {
    pub loader_start: usize,
    pub loader_end: usize,
    pub rel_count: usize,
    pub slots: Vec<NvnGotSlot>,
}

impl NvnSlotsGotReport {
    pub fn format_tsv(&self) -> String {
        let mut s = String::from(
            "# kind: evidence  main NVN fetch slots via GOT and static use sites (nvn_slots_got.py)\nname\tslot\tnuses\tfirst_use\n",
        );
        for slot in &self.slots {
            let first = slot
                .uses
                .first()
                .map_or_else(|| "-".to_owned(), |u| format!("{u:x}"));
            s.push_str(&format!(
                "{}\t{:x}\t{}\t{first}\n",
                slot.name,
                slot.slot,
                slot.uses.len()
            ));
        }
        s
    }

    pub fn format_names(&self) -> String {
        let mut s = String::new();
        for slot in &self.slots {
            s.push_str(&slot.name);
            s.push('\n');
        }
        s
    }

    pub fn summary(&self) -> String {
        let with_uses = self.slots.iter().filter(|s| !s.uses.is_empty()).count();
        let total_uses: usize = self.slots.iter().map(|s| s.uses.len()).sum();
        format!(
            "loader {:#x}..{:#x}: {} names, {} with use sites, {} use sites; {} RELATIVE relocations",
            self.loader_start,
            self.loader_end,
            self.slots.len(),
            with_uses,
            total_uses,
            self.rel_count
        )
    }
}

fn adrp(x: u32, pc: usize) -> i64 {
    let mut imm = i64::from((x >> 29) & 3) | (i64::from((x >> 5) & 0x7ffff) << 2);
    if (imm & (1 << 20)) != 0 {
        imm -= 1 << 21;
    }
    ((pc & !0xfff) as i64) + (imm << 12)
}

fn cstr(d: &[u8], a: usize) -> Result<String> {
    let rel = memchr::memchr(0, d.get(a..).unwrap_or(&[]))
        .ok_or_else(|| PolarError::InvalidInput(format!("unterminated cstr at {a:#x}")))?;
    String::from_utf8(d[a..a + rel].to_vec())
        .map_err(|e| PolarError::InvalidInput(format!("invalid UTF-8 cstr at {a:#x}: {e}")))
}

fn writes(x: u32, r: u32) -> bool {
    let op0 = (x >> 25) & 0xf;
    if (x & 0xfc00_0000) == 0x9400_0000 || (x & 0xffff_fc1f) == 0xd63f_0000 {
        return r <= 18;
    }
    if matches!(op0, 0b1000 | 0b1001 | 0b0101 | 0b1101) {
        return (x & 31) == r;
    }
    if (op0 & 0b0101) == 0b0100 {
        let l = (x >> 22) & 1;
        let hi3 = (x >> 27) & 7;
        if hi3 == 0b101 {
            let wb = matches!((x >> 23) & 3, 1 | 3);
            return (l != 0 && ((x & 31) == r || ((x >> 10) & 31) == r))
                || (wb && ((x >> 5) & 31) == r);
        }
        if hi3 == 0b111 && ((x >> 24) & 3) == 0 {
            let wb = ((x >> 21) & 1) == 0 && matches!((x >> 10) & 3, 1 | 3);
            return (l != 0 && (x & 31) == r) || (wb && ((x >> 5) & 31) == r);
        }
        if hi3 == 0b111 {
            return l != 0 && (x & 31) == r;
        }
        if hi3 == 0b011 {
            return (x & 31) == r;
        }
    }
    false
}

/// Analyze a raw decompressed image starting at the GOT-based NVN proc loader `loader`.
pub fn analyze(d: &[u8], loader: usize, text_end: usize) -> Result<NvnSlotsGotReport> {
    if text_end > d.len() || (loader & 3) != 0 {
        return Err(PolarError::InvalidInput(
            "invalid loader or text_end".to_owned(),
        ));
    }
    let n_words = text_end / 4;
    let w = |i: usize| -> u32 {
        let o = i * 4;
        u32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
    };

    let rel: BTreeMap<usize, usize> = loader_census::got_values(d)
        .into_iter()
        .map(|(k, v)| (k as usize, v as usize))
        .collect();

    // 1) Walk loader until `ret`.
    let mut i = loader / 4;
    let mut reg: BTreeMap<u32, i64> = BTreeMap::new();
    let mut got_of_reg: BTreeMap<u32, usize> = BTreeMap::new();
    let mut cur: Option<String> = None;
    let mut fetched: Option<String> = None;
    let mut slots: BTreeMap<usize, (String, usize)> = BTreeMap::new();
    let mut order: Vec<usize> = Vec::new();
    while i < n_words && w(i) != 0xd65f_03c0 {
        let x = w(i);
        let pc = i * 4;
        if (x & 0x9f00_0000) == 0x9000_0000 {
            let rd = x & 31;
            reg.insert(rd, adrp(x, pc));
            got_of_reg.remove(&rd);
        } else if (x & 0xffc0_0000) == 0x9100_0000 && (x & 31) == 1 {
            if let Some(&base) = reg.get(&((x >> 5) & 31)) {
                let addr = (base + i64::from((x >> 10) & 0xfff)) as usize;
                cur = Some(cstr(d, addr)?);
            }
        } else if (x & 0xffff_fc1f) == 0xd63f_0000 {
            fetched = cur.clone();
        } else if (x & 0xffc0_0000) == 0xf940_0000 {
            let rn = (x >> 5) & 31;
            let rt = x & 31;
            if let Some(&base) = reg.get(&rn) {
                got_of_reg.insert(rt, (base + i64::from(((x >> 10) & 0xfff) * 8)) as usize);
            }
        } else if (x & 0xffc0_0000) == 0xf900_0000 && (x & 31) == 0 {
            let rn = (x >> 5) & 31;
            if let (Some(&g), Some(name)) = (got_of_reg.get(&rn), fetched.take()) {
                let s = rel.get(&g).copied().ok_or_else(|| {
                    PolarError::InvalidInput(format!("GOT entry {g:#x} has no RELATIVE relocation"))
                })?;
                slots.insert(g, (name, s + (((x >> 10) & 0xfff) * 8) as usize));
                order.push(g);
            }
        }
        i += 1;
    }
    let loader_end = i * 4;
    let by_slot: BTreeMap<usize, usize> = slots.iter().map(|(&g, &(_, s))| (s, g)).collect();

    // 2) Scan static uses outside the loader.
    let mut uses: BTreeMap<usize, Vec<usize>> = slots.keys().map(|&g| (g, Vec::new())).collect();
    let offs: BTreeSet<usize> = slots
        .keys()
        .chain(by_slot.keys())
        .map(|&a| a & 0xfff)
        .collect();
    for i in 0..n_words {
        if i >= loader / 4 && i < loader_end / 4 {
            continue;
        }
        let x = w(i);
        if (x & 0xffc0_0000) != 0xf940_0000 {
            continue;
        }
        let off = (((x >> 10) & 0xfff) * 8) as usize;
        let rn = (x >> 5) & 31;
        if rn == 31 || !offs.contains(&(off & 0xfff)) {
            continue;
        }
        let lo = i.saturating_sub(4000);
        for j in (lo..i).rev() {
            let y = w(j);
            if y == 0xd65f_03c0 {
                break;
            }
            if writes(y, rn) {
                if (y & 0x9f00_0000) == 0x9000_0000 && (y & 31) == rn {
                    let a = (adrp(y, j * 4) + off as i64) as usize;
                    if let Some(v) = uses.get_mut(&a) {
                        v.push(i * 4);
                    } else if let Some(&g) = by_slot.get(&a) {
                        if let Some(v) = uses.get_mut(&g) {
                            v.push(i * 4);
                        }
                    }
                }
                break;
            }
        }
    }

    let out_slots = order
        .into_iter()
        .filter_map(|g| {
            let (name, slot) = slots.remove(&g)?;
            let u = uses.remove(&g).unwrap_or_default();
            Some(NvnGotSlot {
                name,
                got: g,
                slot,
                uses: u,
            })
        })
        .collect();

    Ok(NvnSlotsGotReport {
        loader_start: loader,
        loader_end,
        rel_count: rel.len(),
        slots: out_slots,
    })
}
