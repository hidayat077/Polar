//! Spin-wait loop proof & detection (port of `patch_nso.py` "Spin waits"),
//! accelerated by `accel::spin_filter_ex` and parallelized deterministically via `rayon`.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use polar_core::{CancelToken, PolarError, Result};
use rayon::prelude::*;

use crate::accel;
use crate::capstone::{Arm64Disasm, Arm64Insn, Arm64OpKind};
use crate::patch_nso::scan::rd32;

pub const SPIN_PATHS: usize = 256;
pub const SPIN_STEPS: usize = 4096;
pub const SPIN_STORES: usize = 4;

const SPIN_LSE: &[&str] = &[
    "ldadd", "ldclr", "ldeor", "ldset", "ldsmax", "ldsmin", "ldumax", "ldumin",
];
const SPIN_BAD: &[&str] = &[
    "bl", "blr", "br", "ret", "eret", "svc", "hvc", "smc", "brk", "hlt", "udf", "mrs", "msr",
    "sys", "sysl", "wfe", "wfi", "sev", "sevl", "clrex", "dc", "ic", "at", "tlbi", "drps", "dcps1",
    "dcps2", "dcps3", "blraa", "blrab", "blraaz", "blrabz", "braa", "brab", "braaz", "brabz",
    "retaa", "retab", "eretaa", "eretab",
];

/// Compact normalized register identity for spin-wait liveness (`x0..x30`, `sp`, `nzcv`, `v0..v31`, or other).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SpinReg {
    X(u8),
    V(u8),
    Sp,
    Nzcv,
    Other(String),
}

pub fn spin_norm(name: &str) -> Option<SpinReg> {
    match name {
        "fp" => Some(SpinReg::X(29)),
        "lr" => Some(SpinReg::X(30)),
        "wsp" | "sp" => Some(SpinReg::Sp),
        "wzr" | "xzr" | "" => None,
        "nzcv" => Some(SpinReg::Nzcv),
        other => {
            let b = other.as_bytes();
            if b.len() >= 2 && b[1..].iter().all(|c| c.is_ascii_digit()) {
                if matches!(b[0], b'w' | b'x') {
                    if let Ok(n) = other[1..].parse::<u8>() {
                        return Some(SpinReg::X(n));
                    }
                } else if matches!(b[0], b'b' | b'h' | b's' | b'd' | b'q' | b'v') {
                    if let Ok(n) = other[1..].parse::<u8>() {
                        return Some(SpinReg::V(n));
                    }
                }
            }
            Some(SpinReg::Other(other.to_owned()))
        }
    }
}

/// `(registers_read, registers_written)` matching `patch_nso.spin_rw`.
pub fn spin_rw(ins: &Arm64Insn, md: &Arm64Disasm) -> (BTreeSet<SpinReg>, BTreeSet<SpinReg>) {
    let m = ins.mnemonic.as_str();
    let regs: Vec<Option<SpinReg>> = ins
        .operands
        .iter()
        .filter_map(|o| o.reg().map(|r| spin_norm(md.reg_name(r))))
        .collect();
    let ops: BTreeSet<SpinReg> = regs.iter().filter_map(|x| x.clone()).collect();
    if matches!(m, "cbz" | "cbnz" | "tbz" | "tbnz") {
        return (ops, BTreeSet::new());
    }
    if m.starts_with("b.") {
        let mut r = BTreeSet::new();
        r.insert(SpinReg::Nzcv);
        return (r, BTreeSet::new());
    }
    if m == "b" {
        return (BTreeSet::new(), BTreeSet::new());
    }
    if matches!(m, "cmp" | "cmn" | "tst" | "fcmp" | "fcmpe") {
        let mut w = BTreeSet::new();
        w.insert(SpinReg::Nzcv);
        return (ops, w);
    }
    if matches!(m, "ccmp" | "ccmn" | "fccmp" | "fccmpe") {
        let mut r = ops;
        r.insert(SpinReg::Nzcv);
        let mut w = BTreeSet::new();
        w.insert(SpinReg::Nzcv);
        return (r, w);
    }
    let mut r: BTreeSet<SpinReg> = ins
        .regs_read
        .iter()
        .filter_map(|&id| spin_norm(md.reg_name(id)))
        .collect();
    let mut w: BTreeSet<SpinReg> = ins
        .regs_write
        .iter()
        .filter_map(|&id| spin_norm(md.reg_name(id)))
        .collect();
    if m.starts_with("ld") || m.starts_with("prfm") || m.starts_with("prfum") {
        w.extend(ops);
        return (r, w);
    }
    for reg in regs.iter().skip(1).flatten() {
        r.insert(reg.clone());
    }
    if let Some(Some(first)) = regs.first() {
        w.insert(first.clone());
    }
    (r, w)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpinNodeKind {
    Br,
    Pc,
    Ok,
    Rmw,
    Acq,
    Rel,
    Tst,
    Stc,
}

fn spin_kind(ins: &Arm64Insn) -> Option<SpinNodeKind> {
    let m = ins.mnemonic.as_str();
    if matches!(m, "b" | "cbz" | "cbnz" | "tbz" | "tbnz") || m.starts_with("b.") {
        return Some(SpinNodeKind::Br);
    }
    if matches!(m, "adr" | "adrp") {
        return Some(SpinNodeKind::Pc);
    }
    if SPIN_BAD.contains(&m)
        || m.starts_with("st")
        || m.starts_with("cas")
        || m.starts_with("swp")
        || SPIN_LSE.iter().any(|p| m.starts_with(p))
    {
        return None;
    }
    let has_mem = ins
        .operands
        .iter()
        .any(|o| matches!(o.kind, Arm64OpKind::Mem(_)));
    if m.starts_with("ld") || m.starts_with("prfm") || m.starts_with("prfum") {
        if has_mem {
            Some(SpinNodeKind::Ok)
        } else {
            None
        }
    } else if has_mem {
        None
    } else {
        Some(SpinNodeKind::Ok)
    }
}

fn spin_store(ins: &Arm64Insn, md: &Arm64Disasm) -> Option<(Option<SpinReg>, SpinReg)> {
    if !matches!(
        ins.mnemonic.as_str(),
        "str" | "strb" | "strh" | "stur" | "sturb" | "sturh"
    ) || ins.writeback
        || ins.operands.len() != 2
    {
        return None;
    }
    let v_reg = ins.operands[0].reg()?;
    let mem = ins.operands[1].mem()?;
    if mem.index != 0 {
        return None;
    }
    let vn = md.reg_name(v_reg);
    if !(vn.starts_with('w') || vn == "xzr") {
        return None;
    }
    let base = spin_norm(md.reg_name(mem.base))?;
    Some((spin_norm(vn), base))
}

struct SpinCache<'a> {
    img: &'a [u8],
    text_end: usize,
    md: &'a mut Arm64Disasm,
    dec: HashMap<usize, Option<Arm64Insn>>,
    rw: HashMap<usize, (BTreeSet<SpinReg>, BTreeSet<SpinReg>)>,
}

impl<'a> SpinCache<'a> {
    fn new(img: &'a [u8], text_end: usize, md: &'a mut Arm64Disasm) -> Self {
        Self {
            img,
            text_end,
            md,
            dec: HashMap::new(),
            rw: HashMap::new(),
        }
    }

    fn ins(&mut self, a: usize) -> Option<Arm64Insn> {
        if let Some(v) = self.dec.get(&a) {
            return v.clone();
        }
        let decoded = if a + 4 <= self.img.len() {
            let w = rd32(self.img, a);
            self.md.disasm_word(w, a as u64)
        } else {
            None
        };
        self.dec.insert(a, decoded.clone());
        decoded
    }

    fn rw_of(&mut self, a: usize, ins: &Arm64Insn) -> (BTreeSet<SpinReg>, BTreeSet<SpinReg>) {
        if let Some(cached) = self.rw.get(&a) {
            return cached.clone();
        }
        let val = spin_rw(ins, self.md);
        self.rw.insert(a, val.clone());
        val
    }

    fn spin_rmw(&mut self, a: usize) -> Option<(SpinReg, i64, BTreeSet<SpinReg>, Vec<Arm64Insn>)> {
        let l0 = self.ins(a)?;
        let l1 = self.ins(a + 4)?;
        let l2 = self.ins(a + 8)?;
        let l3 = self.ins(a + 12)?;
        if !matches!(l0.mnemonic.as_str(), "ldxr" | "ldaxr")
            || !matches!(l1.mnemonic.as_str(), "add" | "sub")
            || !matches!(l2.mnemonic.as_str(), "stxr" | "stlxr")
            || l3.mnemonic != "cbnz"
        {
            return None;
        }
        if l1.operands.len() != 3 || l1.operands[2].imm().is_none() || l1.op_str.contains("lsl") {
            return None;
        }
        let base = l0.operands.get(1)?.mem()?;
        let st_mem = l2.operands.get(2)?.mem()?;
        if base.disp != 0 || base.index != 0 || st_mem.base != base.base || st_mem.disp != 0 {
            return None;
        }
        let r0_0 = self.md.reg_name(l0.operands.first()?.reg()?);
        let r1_0 = self.md.reg_name(l1.operands.first()?.reg()?);
        let r1_1 = self.md.reg_name(l1.operands.get(1)?.reg()?);
        let r2_0 = self.md.reg_name(l2.operands.first()?.reg()?);
        let r2_1 = self.md.reg_name(l2.operands.get(1)?.reg()?);
        let r3_0 = self.md.reg_name(l3.operands.first()?.reg()?);
        if r1_1 != r0_0
            || r2_1 != r1_0
            || r3_0 != r2_0
            || l3.operands.get(1)?.imm() != Some(a as i64)
        {
            return None;
        }
        let imm = l1.operands[2].imm()?;
        let k = if l1.mnemonic == "add" { imm } else { -imm };
        let base_reg = spin_norm(self.md.reg_name(base.base))?;
        let mut defs = BTreeSet::new();
        for rn in [r0_0, r1_0, r2_0] {
            if let Some(sr) = spin_norm(rn) {
                defs.insert(sr);
            }
        }
        Some((base_reg, k, defs, vec![l0, l1, l2, l3]))
    }

    #[allow(clippy::type_complexity)]
    fn spin_lock(
        &mut self,
        a: usize,
    ) -> Option<(
        SpinNodeKind,
        SpinReg,
        Vec<Arm64Insn>,
        usize,
        usize,
        BTreeSet<SpinReg>,
        BTreeSet<SpinReg>,
    )> {
        if a + 4 > self.text_end || a + 4 > self.img.len() {
            return None;
        }
        let w0 = rd32(self.img, a);
        let is_stlr = (w0 & 0xBFFF_FC1F) == 0x889F_FC1F;
        let is_ldxr = (w0 & 0xBFFF_7C00) == 0x885F_7C00;
        if !is_stlr && !is_ldxr {
            if a + 12 > self.text_end || a + 12 > self.img.len() {
                return None;
            }
            let w1 = rd32(self.img, a + 4);
            let w2 = rd32(self.img, a + 8);
            if (w1 & 0xFF80_001F) != 0x7100_001F || (w2 & 0xFF00_001E) != 0x5400_0000 {
                return None;
            }
        } else if is_ldxr {
            if a + 16 > self.text_end || a + 16 > self.img.len() {
                return None;
            }
            let w1 = rd32(self.img, a + 4);
            if (w1 & 0xFE00_0000) != 0x3400_0000 && (w1 & 0xFF80_001F) != 0x7100_001F {
                return None;
            }
        }
        let l0 = self.ins(a)?;
        let m0 = l0.mnemonic.as_str();
        if !matches!(m0, "ldxr" | "ldaxr" | "stlr" | "ldr" | "ldrb" | "ldrh") {
            return None;
        }
        let plain = |x: &Arm64Insn, idx: usize| -> bool {
            x.operands
                .get(idx)
                .and_then(|o| o.mem())
                .is_some_and(|mm| mm.index == 0 && mm.disp == 0)
        };
        if m0 == "stlr" {
            let r0 = self.md.reg_name(l0.operands.first()?.reg()?);
            if l0.operands.len() == 2 && matches!(r0, "wzr" | "xzr") && plain(&l0, 1) {
                let bn = spin_norm(self.md.reg_name(l0.operands[1].mem()?.base))?;
                let mut uses = BTreeSet::new();
                uses.insert(bn.clone());
                return Some((SpinNodeKind::Rel, bn, vec![l0], 0, 1, uses, BTreeSet::new()));
            }
            return None;
        }
        if matches!(m0, "ldr" | "ldrb" | "ldrh") {
            let r0 = self.md.reg_name(l0.operands.first()?.reg()?);
            let mem = l0.operands.get(1)?.mem()?;
            if l0.operands.len() != 2 || !r0.starts_with('w') || mem.index != 0 || l0.writeback {
                return None;
            }
            let l1 = self.ins(a + 4)?;
            let l2 = self.ins(a + 8)?;
            if l1.mnemonic == "cmp"
                && self.md.reg_name(l1.operands.first()?.reg()?) == r0
                && l1.operands.get(1)?.imm().is_some()
                && matches!(l2.mnemonic.as_str(), "b.eq" | "b.ne")
                && l2.operands.first()?.imm() == Some(a as i64)
            {
                let bn = spin_norm(self.md.reg_name(mem.base))?;
                let mut uses = BTreeSet::new();
                uses.insert(bn.clone());
                let mut defs = BTreeSet::new();
                if let Some(d0) = spin_norm(r0) {
                    defs.insert(d0);
                }
                defs.insert(SpinReg::Nzcv);
                return Some((SpinNodeKind::Tst, bn, vec![l0, l1, l2], 0, 3, uses, defs));
            }
            return None;
        }
        let l1 = self.ins(a + 4)?;
        let l2 = self.ins(a + 8)?;
        let l3 = self.ins(a + 12)?;
        let l4 = self.ins(a + 16)?;
        let l5 = self.ins(a + 20)?;
        let r0_0 = self.md.reg_name(l0.operands.first()?.reg()?);
        if !r0_0.starts_with('w') || !plain(&l0, 1) {
            return None;
        }
        let base_id = l0.operands[1].mem()?.base;
        let bn = spin_norm(self.md.reg_name(base_id))?;

        // 4-insn acq without clrex
        if l1.mnemonic == "cbnz"
            && self.md.reg_name(l1.operands.first()?.reg()?) == r0_0
            && l1.operands.get(1)?.imm() == Some(a as i64)
            && matches!(l2.mnemonic.as_str(), "stxr" | "stlxr")
            && plain(&l2, 2)
            && l2.operands[2].mem()?.base == base_id
            && !matches!(self.md.reg_name(l2.operands.get(1)?.reg()?), "wzr" | "xzr")
            && l3.mnemonic == "cbnz"
            && self.md.reg_name(l3.operands.first()?.reg()?)
                == self.md.reg_name(l2.operands.first()?.reg()?)
            && l3.operands.get(1)?.imm() == Some(a as i64)
        {
            let mut uses = BTreeSet::new();
            uses.insert(bn.clone());
            if let Some(kreg) = spin_norm(self.md.reg_name(l2.operands[1].reg()?)) {
                uses.insert(kreg);
            }
            let mut defs = BTreeSet::new();
            if let Some(d0) = spin_norm(r0_0) {
                defs.insert(d0);
            }
            if let Some(d2) = spin_norm(self.md.reg_name(l2.operands[0].reg()?)) {
                defs.insert(d2);
            }
            return Some((
                SpinNodeKind::Acq,
                bn,
                vec![l0, l1, l2, l3],
                0,
                4,
                uses,
                defs,
            ));
        }

        // 5-insn rel without clrex
        if l1.mnemonic == "cmp"
            && self.md.reg_name(l1.operands.first()?.reg()?) == r0_0
            && l1.operands.get(1)?.imm().is_some()
            && l2.mnemonic == "b.ne"
            && l2.operands.first()?.imm() == Some(a as i64)
            && matches!(l3.mnemonic.as_str(), "stxr" | "stlxr")
            && self.md.reg_name(l3.operands.get(1)?.reg()?) == "wzr"
            && plain(&l3, 2)
            && l3.operands[2].mem()?.base == base_id
            && l4.mnemonic == "cbnz"
            && self.md.reg_name(l4.operands.first()?.reg()?)
                == self.md.reg_name(l3.operands.first()?.reg()?)
            && l4.operands.get(1)?.imm() == Some(a as i64)
        {
            let mut uses = BTreeSet::new();
            uses.insert(bn.clone());
            let mut defs = BTreeSet::new();
            if let Some(d0) = spin_norm(r0_0) {
                defs.insert(d0);
            }
            if let Some(d3) = spin_norm(self.md.reg_name(l3.operands[0].reg()?)) {
                defs.insert(d3);
            }
            defs.insert(SpinReg::Nzcv);
            return Some((
                SpinNodeKind::Rel,
                bn,
                vec![l0, l1, l2, l3, l4],
                0,
                5,
                uses,
                defs,
            ));
        }

        // 6-insn acq with clrex
        if l1.mnemonic == "cbz"
            && self.md.reg_name(l1.operands.first()?.reg()?) == r0_0
            && l1.operands.get(1)?.imm() == Some((a + 16) as i64)
            && l2.mnemonic == "clrex"
            && l3.mnemonic == "b"
            && l3.operands.first()?.imm() == Some(a as i64)
            && matches!(l4.mnemonic.as_str(), "stxr" | "stlxr")
            && plain(&l4, 2)
            && l4.operands[2].mem()?.base == base_id
            && !matches!(self.md.reg_name(l4.operands.get(1)?.reg()?), "wzr" | "xzr")
            && l5.mnemonic == "cbnz"
            && self.md.reg_name(l5.operands.first()?.reg()?)
                == self.md.reg_name(l4.operands.first()?.reg()?)
            && l5.operands.get(1)?.imm() == Some(a as i64)
        {
            let mut uses = BTreeSet::new();
            uses.insert(bn.clone());
            if let Some(kreg) = spin_norm(self.md.reg_name(l4.operands[1].reg()?)) {
                uses.insert(kreg);
            }
            let mut defs = BTreeSet::new();
            if let Some(d0) = spin_norm(r0_0) {
                defs.insert(d0);
            }
            if let Some(d4) = spin_norm(self.md.reg_name(l4.operands[0].reg()?)) {
                defs.insert(d4);
            }
            return Some((
                SpinNodeKind::Acq,
                bn,
                vec![l0, l1, l2, l3, l4, l5],
                0,
                6,
                uses,
                defs,
            ));
        }

        // 6-insn rel with leading clrex at a - 4
        if a >= 4 {
            if let Some(p) = self.ins(a - 4) {
                if p.mnemonic == "clrex"
                    && l1.mnemonic == "cmp"
                    && self.md.reg_name(l1.operands.first()?.reg()?) == r0_0
                    && l1.operands.get(1)?.imm().is_some()
                    && l2.mnemonic == "b.ne"
                    && l2.operands.first()?.imm() == Some((a - 4) as i64)
                    && matches!(l3.mnemonic.as_str(), "stxr" | "stlxr")
                    && self.md.reg_name(l3.operands.get(1)?.reg()?) == "wzr"
                    && plain(&l3, 2)
                    && l3.operands[2].mem()?.base == base_id
                    && l4.mnemonic == "cbnz"
                    && self.md.reg_name(l4.operands.first()?.reg()?)
                        == self.md.reg_name(l3.operands.first()?.reg()?)
                    && l4.operands.get(1)?.imm() == Some(a as i64)
                {
                    let mut uses = BTreeSet::new();
                    uses.insert(bn.clone());
                    let mut defs = BTreeSet::new();
                    if let Some(d0) = spin_norm(r0_0) {
                        defs.insert(d0);
                    }
                    if let Some(d3) = spin_norm(self.md.reg_name(l3.operands[0].reg()?)) {
                        defs.insert(d3);
                    }
                    defs.insert(SpinReg::Nzcv);
                    return Some((
                        SpinNodeKind::Rel,
                        bn,
                        vec![p, l0, l1, l2, l3, l4],
                        1,
                        5,
                        uses,
                        defs,
                    ));
                }
            }
        }
        None
    }
}

/// One node in a verified spin-wait region.
#[derive(Debug, Clone)]
pub struct SpinNode {
    pub kind: SpinNodeKind,
    pub base: Option<SpinReg>,
    pub k: i64,
    pub pre: usize,
    pub ins: Vec<Arm64Insn>,
    pub uses: BTreeSet<SpinReg>,
    pub defs: BTreeSet<SpinReg>,
    pub succ: Vec<usize>,
    pub has_rw: bool,
}

/// Verified spin-wait region with head `head_t`.
#[derive(Debug, Clone)]
pub struct SpinRegion {
    pub head_t: usize,
    pub region: Vec<usize>,
    pub nodes: BTreeMap<usize, SpinNode>,
    pub valid: BTreeSet<usize>,
}

enum Region1Out {
    Region(SpinRegion),
    VaryStores(BTreeSet<usize>),
    None,
}

fn prune(
    nodes: &BTreeMap<usize, SpinNode>,
    head_t: usize,
    ends: &BTreeSet<usize>,
) -> BTreeSet<usize> {
    let mut rpreds: HashMap<usize, Vec<usize>> = HashMap::new();
    for (&a, n) in nodes {
        for &s in &n.succ {
            if s != head_t && nodes.contains_key(&s) {
                rpreds.entry(s).or_default().push(a);
            }
        }
    }
    let mut keep = ends.clone();
    let mut st: Vec<usize> = ends.iter().copied().collect();
    while let Some(cur) = st.pop() {
        if let Some(ps) = rpreds.get(&cur) {
            for &p in ps {
                if keep.insert(p) {
                    st.push(p);
                }
            }
        }
    }
    keep
}

#[allow(clippy::too_many_arguments)]
fn spin_region1(
    cache: &mut SpinCache<'_>,
    head_t: usize,
    hi: usize,
    ban: &BTreeSet<usize>,
    stores: bool,
    head: bool,
    spin_touched: &BTreeSet<usize>,
    saw_stc: &mut bool,
) -> Region1Out {
    let mut nodes: BTreeMap<usize, SpinNode> = BTreeMap::new();
    let mut back: BTreeSet<usize> = BTreeSet::new();
    let mut bad: BTreeSet<usize> = BTreeSet::new();
    let mut inner: BTreeSet<usize> = BTreeSet::new();
    let mut todo: Vec<usize> = vec![head_t];

    while let Some(a) = todo.pop() {
        if nodes.contains_key(&a) || bad.contains(&a) {
            continue;
        }
        if ban.contains(&a) {
            bad.insert(a);
            continue;
        }
        let rmw = if a + 12 <= hi
            && a + 4 <= cache.img.len()
            && (rd32(cache.img, a) & 0x3FE0_0000) == 0x0840_0000
        {
            cache.spin_rmw(a)
        } else {
            None
        };
        let mut lk = if rmw.is_none() {
            cache.spin_lock(a)
        } else {
            None
        };
        if let Some((kind, _, _, _, _, _, _)) = &lk {
            if a == head_t && (*kind == SpinNodeKind::Tst || !head) {
                lk = None;
            }
        }
        let node = if let Some((base, k, defs, ins)) = rmw {
            let mut uses = BTreeSet::new();
            uses.insert(base.clone());
            SpinNode {
                kind: SpinNodeKind::Rmw,
                base: Some(base),
                k,
                pre: 0,
                ins,
                uses,
                defs,
                succ: vec![a + 16],
                has_rw: true,
            }
        } else if let Some((kind, base, ins, pre, post, uses, defs)) = lk {
            let k = match kind {
                SpinNodeKind::Acq => 1,
                SpinNodeKind::Rel => -1,
                _ => 0,
            };
            SpinNode {
                kind,
                base: Some(base),
                k,
                pre,
                ins,
                uses,
                defs,
                succ: vec![a + 4 * post],
                has_rw: true,
            }
        } else {
            if spin_touched.contains(&a) || a + 4 > cache.img.len() {
                bad.insert(a);
                continue;
            }
            let wa = rd32(cache.img, a);
            if (wa & 0x3F00_0000) == 0x0800_0000 && ((wa >> 22) & 1) == 0 {
                bad.insert(a);
                continue;
            }
            let Some(x) = cache.ins(a) else {
                bad.insert(a);
                continue;
            };
            let st = if stores {
                spin_store(&x, cache.md)
            } else {
                None
            };
            if let Some((val_r, base_r)) = st {
                *saw_stc = true;
                let mut uses = BTreeSet::new();
                uses.insert(base_r);
                if let Some(vr) = val_r {
                    uses.insert(vr);
                }
                SpinNode {
                    kind: SpinNodeKind::Stc,
                    base: None,
                    k: 0,
                    pre: 0,
                    ins: vec![x],
                    uses,
                    defs: BTreeSet::new(),
                    succ: vec![a + 4],
                    has_rw: true,
                }
            } else {
                let Some(kind) = spin_kind(&x) else {
                    bad.insert(a);
                    continue;
                };
                let succ = if kind == SpinNodeKind::Br {
                    let Some(t_imm) = x.last_imm() else {
                        bad.insert(a);
                        continue;
                    };
                    let t = t_imm as usize;
                    if x.mnemonic == "b" {
                        vec![t]
                    } else {
                        vec![t, a + 4]
                    }
                } else {
                    vec![a + 4]
                };
                SpinNode {
                    kind,
                    base: None,
                    k: 0,
                    pre: 0,
                    ins: vec![x],
                    uses: BTreeSet::new(),
                    defs: BTreeSet::new(),
                    succ,
                    has_rw: false,
                }
            }
        };

        let pre = node.pre;
        let touches_any = (0..node.ins.len()).any(|i| {
            let off = (a as isize + 4 * (i as isize - pre as isize)) as usize;
            spin_touched.contains(&off)
        });
        if touches_any {
            bad.insert(a);
            continue;
        }
        if node.kind == SpinNodeKind::Rmw {
            inner.insert(a + 4);
            inner.insert(a + 8);
            inner.insert(a + 12);
        } else if matches!(
            node.kind,
            SpinNodeKind::Acq | SpinNodeKind::Rel | SpinNodeKind::Tst
        ) {
            for i in 0..node.ins.len() {
                let off = (a as isize + 4 * (i as isize - pre as isize)) as usize;
                if off != a {
                    inner.insert(off);
                }
            }
        }
        for &s in &node.succ {
            if s == head_t {
                back.insert(a);
            } else if s > head_t && s <= hi {
                todo.push(s);
            }
        }
        nodes.insert(a, node);
    }

    if back.is_empty()
        || inner.iter().any(|x| nodes.contains_key(x))
        || nodes
            .values()
            .any(|n| n.succ.iter().any(|s| inner.contains(s)))
    {
        return Region1Out::None;
    }

    let mut r_set = prune(&nodes, head_t, &back);
    for &a in &r_set {
        if let Some(n) = nodes.get_mut(&a) {
            if !n.has_rw {
                let (u, d) = cache.rw_of(a, &n.ins[0]);
                n.uses = u;
                n.defs = d;
                n.has_rw = true;
            }
        }
    }

    // DFS over paths from head_t to back-edges checking exclusive-add and lock/unlock balance.
    let mut bad_back = BTreeSet::new();
    let mut cnt = [0usize; 2];

    #[allow(clippy::too_many_arguments)]
    fn walk(
        a: usize,
        head_t: usize,
        r_set: &BTreeSet<usize>,
        nodes: &BTreeMap<usize, SpinNode>,
        onpath: &mut BTreeSet<usize>,
        ver: &BTreeMap<SpinReg, u32>,
        delta: &BTreeMap<(bool, SpinReg, u32), i64>,
        bad_back: &mut BTreeSet<usize>,
        cnt: &mut [usize; 2],
    ) -> bool {
        cnt[1] += 1;
        if cnt[1] > SPIN_STEPS {
            return false;
        }
        let Some(n) = nodes.get(&a) else {
            return false;
        };
        let next_delta_owned;
        let cur_delta = if matches!(
            n.kind,
            SpinNodeKind::Rmw | SpinNodeKind::Acq | SpinNodeKind::Rel
        ) {
            let Some(base) = &n.base else { return false };
            let key = (
                n.kind != SpinNodeKind::Rmw,
                base.clone(),
                ver.get(base).copied().unwrap_or(0),
            );
            let mut d2 = delta.clone();
            let nv = d2.get(&key).copied().unwrap_or(0) + n.k;
            if n.kind != SpinNodeKind::Rmw && !(0..=1).contains(&nv) {
                return false;
            }
            d2.insert(key, nv);
            next_delta_owned = d2;
            &next_delta_owned
        } else {
            delta
        };
        let next_ver_owned;
        let cur_ver = if !n.defs.is_empty() {
            let mut v2 = ver.clone();
            for r in &n.defs {
                *v2.entry(r.clone()).or_insert(0) += 1;
            }
            next_ver_owned = v2;
            &next_ver_owned
        } else {
            ver
        };
        for &s in &n.succ {
            if s == head_t {
                cnt[0] += 1;
                if cnt[0] > SPIN_PATHS {
                    return false;
                }
                if cur_delta.values().any(|&v| v != 0) {
                    bad_back.insert(a);
                }
            } else if r_set.contains(&s) {
                if onpath.contains(&s) {
                    return false;
                }
                onpath.insert(s);
                let ok = walk(
                    s, head_t, r_set, nodes, onpath, cur_ver, cur_delta, bad_back, cnt,
                );
                onpath.remove(&s);
                if !ok {
                    return false;
                }
            }
        }
        true
    }

    let mut onpath = BTreeSet::new();
    onpath.insert(head_t);
    if !walk(
        head_t,
        head_t,
        &r_set,
        &nodes,
        &mut onpath,
        &BTreeMap::new(),
        &BTreeMap::new(),
        &mut bad_back,
        &mut cnt,
    ) {
        return Region1Out::None;
    }

    let valid: BTreeSet<usize> = back.difference(&bad_back).copied().collect();
    if valid.is_empty() {
        return Region1Out::None;
    }
    r_set = prune(&nodes, head_t, &valid);

    let mut live: BTreeMap<usize, BTreeSet<SpinReg>> =
        r_set.iter().map(|&a| (a, BTreeSet::new())).collect();
    let mut more = true;
    while more {
        more = false;
        for &a in r_set.iter().rev() {
            let n = &nodes[&a];
            let mut out = BTreeSet::new();
            for &s in &n.succ {
                if s == head_t {
                    if valid.contains(&a) {
                        if let Some(lt) = live.get(&head_t) {
                            out.extend(lt.iter().cloned());
                        }
                    }
                } else if r_set.contains(&s) {
                    if let Some(ls) = live.get(&s) {
                        out.extend(ls.iter().cloned());
                    }
                }
            }
            let mut new_l = n.uses.clone();
            for r in out {
                if !n.defs.contains(&r) {
                    new_l.insert(r);
                }
            }
            if live.get(&a) != Some(&new_l) {
                live.insert(a, new_l);
                more = true;
            }
        }
    }

    let mut defs = BTreeSet::new();
    for &a in &r_set {
        defs.extend(nodes[&a].defs.iter().cloned());
    }
    let stc_count = r_set
        .iter()
        .filter(|&&a| nodes[&a].kind == SpinNodeKind::Stc)
        .count();
    if stc_count > 0 {
        let has_poll = r_set.iter().any(|&a| {
            let n = &nodes[&a];
            matches!(
                n.kind,
                SpinNodeKind::Rmw | SpinNodeKind::Acq | SpinNodeKind::Rel | SpinNodeKind::Tst
            ) || n.ins[0].mnemonic.starts_with("ld")
        });
        if !has_poll {
            return Region1Out::None;
        }
    }
    let vary: BTreeSet<usize> = r_set
        .iter()
        .copied()
        .filter(|&a| {
            let n = &nodes[&a];
            n.kind == SpinNodeKind::Stc && n.uses.iter().any(|r| defs.contains(r))
        })
        .collect();
    if !vary.is_empty() {
        return Region1Out::VaryStores(vary);
    }
    if stc_count > SPIN_STORES {
        return Region1Out::None;
    }
    if live
        .get(&head_t)
        .is_some_and(|lt| lt.iter().any(|r| defs.contains(r)))
    {
        return Region1Out::None;
    }

    Region1Out::Region(SpinRegion {
        head_t,
        region: r_set.into_iter().collect(),
        nodes,
        valid,
    })
}

/// Analyze one candidate spin-wait head `head_t` with back-edges `bes`.
pub fn spin_region(
    img: &[u8],
    text_end: usize,
    head_t: usize,
    bes: &[usize],
    data_blocks: &[(usize, usize)],
    spin_touched: &BTreeSet<usize>,
    md: &mut Arm64Disasm,
) -> Option<SpinRegion> {
    let hi = *bes.iter().max()?;
    if !accel::spin_filter(img, text_end, &[(head_t as u32, hi as u32)], data_blocks)
        .first()
        .copied()
        .unwrap_or(false)
    {
        // Note: `spin_filter` already checks DATA_BLOCKS, standalone rmw3/rmw4, spin_quick, and prefix self-mod.
        return None;
    }
    let mut cache = SpinCache::new(img, text_end, md);
    let lk = cache.spin_lock(head_t);
    let head_modes: &[bool] = match lk {
        Some((SpinNodeKind::Acq | SpinNodeKind::Rel, _, _, _, _, _, _)) => &[true, false],
        _ => &[true],
    };

    for &head_mode in head_modes {
        let mut ban = BTreeSet::new();
        let mut saw_stc = false;
        let mut g_res: Option<SpinRegion> = None;
        for _ in 0..8 {
            let mut step_stc = false;
            match spin_region1(
                &mut cache,
                head_t,
                hi,
                &ban,
                true,
                head_mode,
                spin_touched,
                &mut step_stc,
            ) {
                Region1Out::Region(r) => {
                    if step_stc {
                        saw_stc = true;
                    }
                    g_res = Some(r);
                    break;
                }
                Region1Out::VaryStores(v) => {
                    if step_stc {
                        saw_stc = true;
                    }
                    ban.extend(v);
                }
                Region1Out::None => {
                    if step_stc {
                        saw_stc = true;
                    }
                    break;
                }
            }
        }
        let old = if ban.is_empty() && !saw_stc {
            g_res.clone()
        } else {
            let mut dummy = false;
            match spin_region1(
                &mut cache,
                head_t,
                hi,
                &BTreeSet::new(),
                false,
                head_mode,
                spin_touched,
                &mut dummy,
            ) {
                Region1Out::Region(r) => Some(r),
                _ => None,
            }
        };
        let chosen = match (g_res, old) {
            (Some(g), Some(o)) if o.valid.is_subset(&g.valid) => Some(g),
            (Some(g), None) => Some(g),
            (_, o) => o,
        };
        if chosen.is_some() {
            return chosen;
        }
    }
    None
}

/// Find all verified spin-wait regions across `spin_cand`, pre-filtered by `accel::spin_filter_ex`
/// and evaluated in parallel across `workers` threads with 100% deterministic ascending head order.
#[allow(clippy::too_many_arguments)]
pub fn find_spin_regions(
    img: &[u8],
    text_end: usize,
    spin_cand: &BTreeMap<usize, Vec<usize>>,
    data_blocks: &[(usize, usize)],
    spin_touched: &BTreeSet<usize>,
    workers: usize,
    cancel: &CancelToken,
    mut on_progress: impl FnMut(usize, usize),
) -> Result<Vec<SpinRegion>> {
    if spin_cand.is_empty() {
        return Ok(Vec::new());
    }
    let all_heads: Vec<(usize, usize)> = spin_cand
        .iter()
        .filter_map(|(&t, bes)| Some((t, *bes.iter().max()?)))
        .collect();
    let head_pairs_u32: Vec<(u32, u32)> = all_heads
        .iter()
        .map(|&(t, hi)| (t as u32, hi as u32))
        .collect();
    let touched_u32: Vec<u32> = spin_touched.iter().map(|&a| a as u32).collect();
    let keep = accel::spin_filter_ex(img, text_end, &head_pairs_u32, data_blocks, &touched_u32);
    let surviving: Vec<usize> = all_heads
        .into_iter()
        .zip(keep)
        .filter_map(|((t, _), k)| if k { Some(t) } else { None })
        .collect();
    if surviving.is_empty() {
        return Ok(Vec::new());
    }

    if workers < 2 || surviving.len() < 2 {
        let mut md = Arm64Disasm::new(true)?;
        let mut out = Vec::new();
        let total = surviving.len();
        for (i, t) in surviving.into_iter().enumerate() {
            cancel.check()?;
            if let Some(bes) = spin_cand.get(&t) {
                if let Some(g) =
                    spin_region(img, text_end, t, bes, data_blocks, spin_touched, &mut md)
                {
                    out.push(g);
                }
            }
            on_progress(i + 1, total);
        }
        return Ok(out);
    }

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(workers.min(surviving.len()))
        .build()
        .map_err(|e| PolarError::InvalidInput(format!("rayon pool: {e}")))?;

    let results: Result<Vec<Option<SpinRegion>>> = pool.install(|| {
        surviving
            .par_iter()
            .map_init(
                || Arm64Disasm::new(true),
                |md_res, &t| {
                    cancel.check()?;
                    let md = match md_res {
                        Ok(m) => m,
                        Err(e) => return Err(PolarError::InvalidInput(e.to_string())),
                    };
                    let Some(bes) = spin_cand.get(&t) else {
                        return Ok(None);
                    };
                    Ok(spin_region(
                        img,
                        text_end,
                        t,
                        bes,
                        data_blocks,
                        spin_touched,
                        md,
                    ))
                },
            )
            .collect()
    });
    let mut out: Vec<SpinRegion> = results?.into_iter().flatten().collect();
    out.sort_by_key(|g| g.head_t);
    Ok(out)
}
