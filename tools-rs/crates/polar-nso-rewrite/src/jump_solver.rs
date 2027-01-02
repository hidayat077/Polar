//! Offset jump tables proved by relational dataflow over a function's control flow
//! (port of `dm/tools/jump_solver.py`).
//!
//! Uses a fixed-size stack `[u64; 64]` 4096-bit bitset (`BitSet4096`) to track root
//! low-12-bit sets with zero heap allocations per domain operation.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::rc::Rc;

use crate::capstone::{Arm64Disasm, Arm64Ext, Arm64Insn, Arm64Op, Arm64OpKind};

pub const M32: u64 = 0xFFFF_FFFF;
pub const M64: u64 = u64::MAX;
pub const LOW: u64 = 0xFFF;
pub const MAXC: usize = 8;
pub const MAXN: u64 = 1 << 16;
pub const ENUM: u64 = 1 << 12;
pub const WIDEN: usize = 6;
pub const OUTER: usize = 16;
pub const STEPS: usize = 3_000_000;

const TRAPS: &[&str] = &["brk", "udf", "hlt", "eret", "drps", "eretaa", "eretab"];
const RETS: &[&str] = &["ret", "retaa", "retab"];
const BLRS: &[&str] = &["blr", "blraa", "blrab", "blraaz", "blrabz"];
const BRS: &[&str] = &["braa", "brab", "braaz", "brabz"];
const CONDS: &[&str] = &[
    "eq", "ne", "hs", "cs", "lo", "cc", "mi", "pl", "vs", "vc", "hi", "ls", "ge", "lt", "gt", "le",
    "al", "nv",
];

#[inline]
fn mask_w(w: u8) -> u64 {
    if w == 32 {
        M32
    } else {
        M64
    }
}

/// Fixed 4096-bit set for low-12-bit value tracking.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct BitSet4096(pub [u64; 64]);

impl BitSet4096 {
    pub const EMPTY: Self = Self([0u64; 64]);
    pub const FULL: Self = Self([u64::MAX; 64]);

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.0.iter().all(|&w| w == 0)
    }

    #[inline]
    pub fn is_full(&self) -> bool {
        self.0.iter().all(|&w| w == u64::MAX)
    }

    #[inline]
    pub fn set(&mut self, bit: usize) {
        self.0[bit >> 6] |= 1u64 << (bit & 63);
    }

    #[inline]
    pub fn contains(&self, bit: usize) -> bool {
        (self.0[bit >> 6] & (1u64 << (bit & 63))) != 0
    }

    #[inline]
    pub fn bitand(&self, other: &Self) -> Self {
        let mut out = [0u64; 64];
        for i in 0..64 {
            out[i] = self.0[i] & other.0[i];
        }
        Self(out)
    }

    #[inline]
    pub fn bitor(&self, other: &Self) -> Self {
        let mut out = [0u64; 64];
        for i in 0..64 {
            out[i] = self.0[i] | other.0[i];
        }
        Self(out)
    }

    pub fn for_each_bit(&self, mut f: impl FnMut(u64)) {
        for (wi, &word) in self.0.iter().enumerate() {
            let mut w = word;
            let base = (wi as u64) << 6;
            while w != 0 {
                let tz = u64::from(w.trailing_zeros());
                f(base + tz);
                w &= w - 1;
            }
        }
    }

    pub fn pattern(lo: u64, hi: u64) -> Self {
        if hi < lo {
            return Self::EMPTY;
        }
        if hi - lo >= LOW {
            return Self::FULL;
        }
        let a = (lo & LOW) as usize;
        let b = (hi & LOW) as usize;
        let mut out = Self::EMPTY;
        if a <= b {
            for bit in a..=b {
                out.set(bit);
            }
        } else {
            for bit in 0..=b {
                out.set(bit);
            }
            for bit in a..4096 {
                out.set(bit);
            }
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Op {
    W,
    And(u64),
    Not(u8),
    Add(i128, u8),
}

fn apply_chain(chain: &[Op], mut v: u64) -> u64 {
    for &op in chain {
        match op {
            Op::W => v &= M32,
            Op::And(m) => v &= m,
            Op::Not(w) => v = (!v) & mask_w(w),
            Op::Add(delta, w) => {
                let m = u128::from(mask_w(w));
                let res = (i128::from(v) + delta) as u128 & m;
                v = res as u64;
            }
        }
    }
    v
}

fn is_masked(chain: &[Op]) -> bool {
    chain.iter().any(|op| matches!(*op, Op::And(m) if m <= LOW))
}

fn top_bound(chain: &[Op], w: u8) -> u64 {
    let mut hi = mask_w(w);
    for &op in chain {
        match op {
            Op::W => hi = hi.min(M32),
            Op::And(m) => hi = hi.min(m),
            Op::Not(w2) | Op::Add(_, w2) => hi = mask_w(w2),
        }
    }
    hi
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Abs {
    lo: u64,
    hi: u64,
    bits: BitSet4096,
}

impl Abs {
    fn new(lo: u64, hi: u64, bits: BitSet4096) -> Self {
        Self {
            lo,
            hi,
            bits: bits.bitand(&BitSet4096::pattern(lo, hi)),
        }
    }

    fn of_iter(iter: impl IntoIterator<Item = u64>) -> Self {
        let mut lo = u64::MAX;
        let mut hi = 0u64;
        let mut any = false;
        let mut bs = BitSet4096::EMPTY;
        for v in iter {
            any = true;
            if v < lo {
                lo = v;
            }
            if v > hi {
                hi = v;
            }
            bs.set((v & LOW) as usize);
        }
        if !any {
            Self {
                lo: 1,
                hi: 0,
                bits: BitSet4096::EMPTY,
            }
        } else {
            Self::new(lo, hi, bs)
        }
    }

    fn empty(&self) -> bool {
        self.lo > self.hi || self.bits.is_empty()
    }

    fn members(&self) -> Option<Vec<u64>> {
        if self.empty() {
            return Some(Vec::new());
        }
        if self.hi - self.lo < ENUM {
            let mut out = Vec::new();
            for v in self.lo..=self.hi {
                if self.bits.contains((v & LOW) as usize) {
                    out.push(v);
                }
            }
            return Some(out);
        }
        None
    }

    fn union(&self, o: &Self) -> Self {
        if self.empty() {
            return *o;
        }
        if o.empty() {
            return *self;
        }
        Self::new(
            self.lo.min(o.lo),
            self.hi.max(o.hi),
            self.bits.bitor(&o.bits),
        )
    }

    fn con(&self) -> Constraint {
        mk_con(self.lo, self.hi, self.bits, 0, M32)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Constraint {
    lo: u64,
    hi: u64,
    bits: BitSet4096,
    lo32: u64,
    hi32: u64,
}

fn mk_con(
    mut lo: u64,
    mut hi: u64,
    mut bs: BitSet4096,
    mut lo32: u64,
    mut hi32: u64,
) -> Constraint {
    if hi <= M32 {
        if lo > lo32 {
            lo32 = lo;
        }
        if hi < hi32 {
            hi32 = hi;
        }
        lo = lo32;
        hi = hi32;
    }
    if !bs.is_empty() {
        if hi >= lo && hi - lo < LOW {
            bs = bs.bitand(&BitSet4096::pattern(lo, hi));
        }
        if !bs.is_empty() && hi32 >= lo32 && hi32 - lo32 < LOW {
            bs = bs.bitand(&BitSet4096::pattern(lo32, hi32));
        }
    }
    Constraint {
        lo,
        hi,
        bits: bs,
        lo32,
        hi32,
    }
}

fn cunion(a: &Constraint, b: &Constraint) -> Constraint {
    mk_con(
        a.lo.min(b.lo),
        a.hi.max(b.hi),
        a.bits.bitor(&b.bits),
        a.lo32.min(b.lo32),
        a.hi32.max(b.hi32),
    )
}

const DEF32: Constraint = Constraint {
    lo: 0,
    hi: M32,
    bits: BitSet4096::FULL,
    lo32: 0,
    hi32: M32,
};

const DEF64: Constraint = Constraint {
    lo: 0,
    hi: M64,
    bits: BitSet4096::FULL,
    lo32: 0,
    hi32: M32,
};

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Root {
    Zero,
    Seed(usize, u8, u8),
    Def(usize, u8, u8),
    Entry(usize, u8, u8),
    ConstLink(usize, u8, u8),
    Phi(i64, u8, u8),
    Narrow(Box<Root>, Vec<Op>, u8),
    Detach(Box<Root>, u8, u8),
    DetachPhi(i64, u8, u8, u8),
}

impl Root {
    fn width(&self) -> u8 {
        match self {
            Self::Zero => 64,
            Self::Seed(_, _, w)
            | Self::Def(_, _, w)
            | Self::Entry(_, _, w)
            | Self::ConstLink(_, _, w)
            | Self::Phi(_, _, w)
            | Self::Narrow(_, _, w)
            | Self::Detach(_, _, w)
            | Self::DetachPhi(_, _, _, w) => *w,
        }
    }

    fn default_con(&self) -> Constraint {
        match self.width() {
            32 => DEF32,
            64 => DEF64,
            w => Constraint {
                lo: 0,
                hi: mask_w(w),
                bits: BitSet4096::FULL,
                lo32: 0,
                hi32: M32,
            },
        }
    }
}

fn widen_con(old: &Constraint, new: &Constraint, root: &Root) -> Constraint {
    if new == old {
        return *new;
    }
    let d = root.default_con();
    let (lo, hi) = if (new.lo, new.hi) == (old.lo, old.hi) {
        (new.lo, new.hi)
    } else {
        (d.lo, d.hi)
    };
    let (lo32, hi32) = if (new.lo32, new.hi32) == (old.lo32, old.hi32) {
        (new.lo32, new.hi32)
    } else {
        (d.lo32, d.hi32)
    };
    let bits = if new.bits == old.bits {
        new.bits
    } else {
        BitSet4096::FULL
    };
    mk_con(lo, hi, bits, lo32, hi32)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Val {
    Const {
        values: BTreeSet<u64>,
        numbers: BTreeSet<u64>,
    },
    Sym {
        root: Root,
        chain: Vec<Op>,
    },
    TableTarget {
        load_k: usize,
        bases: BTreeSet<u64>,
        shift: u32,
    },
    Unknown,
}

impl Val {
    fn zero() -> Self {
        let mut s = BTreeSet::new();
        s.insert(0);
        Self::Const {
            values: s.clone(),
            numbers: s,
        }
    }

    fn addresses(&self) -> BTreeSet<u64> {
        match self {
            Self::Const { values, numbers } => values
                .iter()
                .copied()
                .filter(|x| !numbers.contains(x) || *x >= 0x1000)
                .collect(),
            _ => BTreeSet::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FlagKind {
    Cmp,
    Tst,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FlagState {
    kind: FlagKind,
    val: Val,
    imm: u64,
    width: u8,
    reg: u8,
}

#[derive(Clone)]
struct State {
    regs: [Rc<Val>; 31],
    cons: BTreeMap<Root, Rc<Constraint>>,
    flags: Option<FlagState>,
}

impl PartialEq for State {
    fn eq(&self, other: &Self) -> bool {
        if self.flags != other.flags || self.cons.len() != other.cons.len() {
            return false;
        }
        for i in 0..31usize {
            let a = &self.regs[i];
            let b = &other.regs[i];
            if !Rc::ptr_eq(a, b) && **a != **b {
                return false;
            }
        }
        for (k, va) in &self.cons {
            let Some(vb) = other.cons.get(k) else {
                return false;
            };
            if !Rc::ptr_eq(va, vb) && **va != **vb {
                return false;
            }
        }
        true
    }
}

impl Eq for State {}

impl State {
    fn con(&self, root: &Root) -> Constraint {
        self.cons
            .get(root)
            .map(|c| **c)
            .unwrap_or_else(|| root.default_con())
    }

    #[inline]
    fn set_con(&mut self, root: Root, c: Constraint) {
        self.cons.insert(root, Rc::new(c));
    }

    fn tidy(&mut self) {
        if self.cons.is_empty() {
            return;
        }
        let mut live: [Option<&Root>; 32] = [None; 32];
        let mut n = 0usize;
        for v in &self.regs {
            if let Val::Sym { root, .. } = v.as_ref() {
                live[n] = Some(root);
                n += 1;
            }
        }
        if let Some(fl) = &self.flags {
            if let Val::Sym { root, .. } = &fl.val {
                live[n] = Some(root);
                n += 1;
            }
        }
        let live_slice = &live[..n];
        self.cons
            .retain(|r, c| live_slice.contains(&Some(r)) && **c != r.default_con());
    }
}

fn image_bits(bs: &BitSet4096, op: Op) -> BitSet4096 {
    if matches!(op, Op::W | Op::Not(_) | Op::Add(_, _)) && bs.is_full() {
        return BitSet4096::FULL;
    }
    let mut out = BitSet4096::EMPTY;
    if let Op::And(m) = op {
        if bs.is_full() {
            for b in 0..4096u64 {
                out.set(((b & m) & LOW) as usize);
            }
            return out;
        }
    }
    let slice = [op];
    bs.for_each_bit(|b| {
        out.set((apply_chain(&slice, b) & LOW) as usize);
    });
    out
}

fn eval_val(st: &State, v: &Val) -> Option<Abs> {
    match v {
        Val::Const { values, .. } => Some(Abs::of_iter(values.iter().copied())),
        Val::Sym { root, chain } => {
            let c = st.con(root);
            if is_masked(chain) {
                let mut vals = Vec::new();
                c.bits.for_each_bit(|b| vals.push(apply_chain(chain, b)));
                return Some(Abs::of_iter(vals));
            }
            if c.hi >= c.lo && c.hi - c.lo < ENUM {
                let mut vals = Vec::new();
                for x in c.lo..=c.hi {
                    if c.bits.contains((x & LOW) as usize) {
                        vals.push(apply_chain(chain, x));
                    }
                }
                return Some(Abs::of_iter(vals));
            }
            let low32 = chain.first() == Some(&Op::W);
            if low32 && c.hi32 >= c.lo32 && c.hi32 - c.lo32 < ENUM {
                let mut vals = Vec::new();
                for x in c.lo32..=c.hi32 {
                    if c.bits.contains((x & LOW) as usize) {
                        vals.push(apply_chain(chain, x));
                    }
                }
                return Some(Abs::of_iter(vals));
            }
            let (mut lo, mut hi, mut bs) = (c.lo, c.hi, c.bits);
            for (i, &op) in chain.iter().enumerate() {
                match op {
                    Op::W => {
                        if hi <= M32 {
                            // keep lo, hi
                        } else if i == 0 {
                            lo = c.lo32;
                            hi = c.hi32;
                        } else {
                            lo = 0;
                            hi = M32;
                        }
                    }
                    Op::And(m) => {
                        lo = 0;
                        hi = hi.min(m);
                    }
                    Op::Not(w) => {
                        let m = mask_w(w);
                        if hi <= m {
                            let nlo = m - hi;
                            let nhi = m - lo;
                            lo = nlo;
                            hi = nhi;
                        } else {
                            lo = 0;
                            hi = m;
                        }
                    }
                    Op::Add(delta, w) => {
                        let m = i128::from(mask_w(w));
                        let nlo = i128::from(lo) + delta;
                        let nhi = i128::from(hi) + delta;
                        if nlo >= 0 && nhi <= m {
                            lo = nlo as u64;
                            hi = nhi as u64;
                        } else {
                            lo = 0;
                            hi = mask_w(w);
                        }
                    }
                }
                bs = image_bits(&bs, op);
            }
            Some(Abs::new(lo, hi, bs))
        }
        _ => None,
    }
}

#[derive(Clone, Copy)]
enum PredKey {
    Cmp(&'static str, u64, u8),
    Tst(u64, bool),
    Bit(u32, bool),
    Zero(bool),
}

fn canonical_cond(cond: &str, taken: bool) -> Option<&'static str> {
    let c = match cond {
        "cs" => "hs",
        "cc" => "lo",
        "eq" => "eq",
        "ne" => "ne",
        "hi" => "hi",
        "ls" => "ls",
        "hs" => "hs",
        "lo" => "lo",
        "gt" => "gt",
        "le" => "le",
        "ge" => "ge",
        "lt" => "lt",
        _ => return None,
    };
    if taken {
        Some(c)
    } else {
        Some(match c {
            "eq" => "ne",
            "ne" => "eq",
            "hi" => "ls",
            "ls" => "hi",
            "hs" => "lo",
            "lo" => "hs",
            "gt" => "le",
            "le" => "gt",
            "ge" => "lt",
            "lt" => "ge",
            _ => return None,
        })
    }
}

fn cond_interval(
    cond: &str,
    imm: u64,
    w: u8,
    taken: bool,
) -> Option<(Option<(u64, u64)>, &'static str)> {
    let m = mask_w(w);
    let imm = imm & m;
    let c = canonical_cond(cond, taken)?;
    let interval = match c {
        "eq" => Some((imm, imm)),
        "hi" => {
            if imm == m {
                Some((1, 0)) // empty -> unreachable
            } else {
                Some((imm + 1, m))
            }
        }
        "ls" => Some((0, imm)),
        "hs" => Some((imm, m)),
        "lo" => {
            if imm == 0 {
                Some((1, 0)) // empty -> unreachable
            } else {
                Some((0, imm - 1))
            }
        }
        _ => None,
    };
    Some((interval, c))
}

fn eval_pred(key: PredKey, x: u64) -> bool {
    match key {
        PredKey::Cmp(c, imm_raw, w) => {
            let m = mask_w(w);
            let imm = imm_raw & m;
            let sign = 1u64 << (w - 1);
            let to_s = |v: u64| -> i128 {
                if (v & sign) != 0 {
                    i128::from(v) - (1i128 << w)
                } else {
                    i128::from(v)
                }
            };
            match c {
                "eq" => x == imm,
                "ne" => x != imm,
                "hi" => x > imm,
                "ls" => x <= imm,
                "hs" => x >= imm,
                "lo" => x < imm,
                "gt" => to_s(x) > to_s(imm),
                "le" => to_s(x) <= to_s(imm),
                "ge" => to_s(x) >= to_s(imm),
                "lt" => to_s(x) < to_s(imm),
                _ => true,
            }
        }
        PredKey::Tst(mask, zero) => {
            if zero {
                (x & mask) == 0
            } else {
                (x & mask) != 0
            }
        }
        PredKey::Bit(bit, zero) => {
            let is_set = if bit < 64 {
                ((x >> bit) & 1) != 0
            } else {
                false
            };
            if zero {
                !is_set
            } else {
                is_set
            }
        }
        PredKey::Zero(zero) => {
            if zero {
                x == 0
            } else {
                x != 0
            }
        }
    }
}

fn filter_bits(chain: &[Op], bs: &BitSet4096, key: PredKey, low: bool) -> BitSet4096 {
    let mut out = BitSet4096::EMPTY;
    bs.for_each_bit(|b| {
        let out_v = apply_chain(chain, b);
        let test_v = if low { out_v & LOW } else { out_v };
        if eval_pred(key, test_v) {
            out.set(b as usize);
        }
    });
    out
}

fn refine(
    st: &mut State,
    v: &Val,
    reg: Option<u8>,
    key: PredKey,
    interval: Option<(u64, u64)>,
    low: bool,
) -> bool {
    match v {
        Val::Const { values, numbers } => {
            let keep: BTreeSet<u64> = values
                .iter()
                .copied()
                .filter(|&x| eval_pred(key, x))
                .collect();
            if keep.is_empty() {
                return false;
            }
            if let Some(r) = reg {
                if *st.regs[usize::from(r)] == *v {
                    let keep_nums: BTreeSet<u64> = numbers.intersection(&keep).copied().collect();
                    st.regs[usize::from(r)] = Rc::new(Val::Const {
                        values: keep,
                        numbers: keep_nums,
                    });
                }
            }
            true
        }
        Val::Sym { root, chain } => {
            let c0 = st.con(root);
            let (mut lo, mut hi, mut bs, mut lo32, mut hi32) =
                (c0.lo, c0.hi, c0.bits, c0.lo32, c0.hi32);
            if is_masked(chain) {
                bs = filter_bits(chain, &bs, key, false);
            } else if hi >= lo && hi - lo < ENUM {
                let mut keep = Vec::new();
                for x in lo..=hi {
                    if bs.contains((x & LOW) as usize) && eval_pred(key, apply_chain(chain, x)) {
                        keep.push(x);
                    }
                }
                if keep.is_empty() {
                    return false;
                }
                let a = Abs::of_iter(keep);
                lo = a.lo;
                hi = a.hi;
                bs = a.bits;
            } else if chain.first() == Some(&Op::W) && hi32 >= lo32 && hi32 - lo32 < ENUM {
                let mut keep = Vec::new();
                for x in lo32..=hi32 {
                    if bs.contains((x & LOW) as usize) && eval_pred(key, apply_chain(chain, x)) {
                        keep.push(x);
                    }
                }
                if keep.is_empty() {
                    return false;
                }
                let a = Abs::of_iter(keep);
                lo32 = a.lo;
                hi32 = a.hi;
                bs = a.bits;
            } else {
                if low {
                    bs = filter_bits(chain, &bs, key, true);
                }
                if let Some((mut plo, mut phi)) = interval {
                    let mut ok = true;
                    for i in (0..chain.len()).rev() {
                        match chain[i] {
                            Op::W => {
                                if i == 0 && hi <= M32 {
                                    continue;
                                }
                                if i == 0 {
                                    lo32 = lo32.max(plo);
                                    hi32 = hi32.min(phi);
                                    plo = 0;
                                    phi = M64;
                                    break;
                                }
                                if top_bound(&chain[..i], root.width()) > M32 {
                                    ok = false;
                                    break;
                                }
                            }
                            Op::Not(w) => {
                                let m = mask_w(w);
                                if phi > m {
                                    ok = false;
                                    break;
                                }
                                let nlo = m - phi;
                                let nhi = m - plo;
                                plo = nlo;
                                phi = nhi;
                            }
                            Op::Add(delta, w) => {
                                let m = i128::from(mask_w(w));
                                let nlo = i128::from(plo) - delta;
                                let nhi = i128::from(phi) - delta;
                                if nlo < 0 || nhi > m {
                                    ok = false;
                                    break;
                                }
                                plo = nlo as u64;
                                phi = nhi as u64;
                            }
                            Op::And(_) => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    if ok {
                        lo = lo.max(plo);
                        hi = hi.min(phi);
                    } else {
                        let Some(a) = eval_val(st, v) else {
                            return true;
                        };
                        let lo2 = a.lo.max(interval.map_or(0, |x| x.0));
                        let hi2 = a.hi.min(interval.map_or(M64, |x| x.1));
                        if lo2 > hi2 || a.bits.bitand(&BitSet4096::pattern(lo2, hi2)).is_empty() {
                            return false;
                        }
                        let own = Root::Narrow(Box::new(root.clone()), chain.clone(), 64);
                        let replacement = Val::Sym {
                            root: own.clone(),
                            chain: Vec::new(),
                        };
                        let rep_rc = Rc::new(replacement.clone());
                        for r in &mut st.regs {
                            if **r == *v {
                                *r = Rc::clone(&rep_rc);
                            }
                        }
                        st.set_con(own, mk_con(lo2, hi2, a.bits, 0, M32));
                        if let Some(fl) = &mut st.flags {
                            if fl.val == *v {
                                fl.val = replacement;
                            }
                        }
                        return true;
                    }
                }
            }
            let c = mk_con(lo, hi, bs, lo32, hi32);
            if c.lo > c.hi || c.lo32 > c.hi32 || c.bits.is_empty() {
                return false;
            }
            st.set_con(root.clone(), c);
            true
        }
        _ => true,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RegSpec {
    Gpr(u8, u8), // (0..=30, 32 or 64)
    Zr,
}

fn parse_reg_name(n: &str) -> Option<RegSpec> {
    match n {
        "xzr" | "wzr" => Some(RegSpec::Zr),
        "lr" => Some(RegSpec::Gpr(30, 64)),
        "fp" => Some(RegSpec::Gpr(29, 64)),
        _ => {
            let b = n.as_bytes();
            if b.len() >= 2
                && matches!(b[0], b'x' | b'w')
                && b[1..].iter().all(|c| c.is_ascii_digit())
            {
                let idx = n[1..].parse::<u8>().ok()?;
                if idx <= 30 {
                    return Some(RegSpec::Gpr(idx, if b[0] == b'x' { 64 } else { 32 }));
                }
            }
            None
        }
    }
}

fn op_reg(md: &Arm64Disasm, op: &Arm64Op) -> Option<RegSpec> {
    let rid = op.reg()?;
    parse_reg_name(md.reg_name(rid))
}

fn op_imm(op: &Arm64Op) -> Option<i64> {
    let mut v = op.imm()?;
    if op.shift.is_lsl && op.shift.value != 0 {
        v = v.wrapping_shl(op.shift.value);
    }
    Some(v)
}

fn table_load_info(m: &str) -> Option<(usize, bool)> {
    match m {
        "ldrsw" => Some((4, true)),
        "ldrb" => Some((1, false)),
        "ldrsb" => Some((1, true)),
        "ldrh" => Some((2, false)),
        "ldrsh" => Some((2, true)),
        _ => None,
    }
}

fn read_table_entry(img: &[u8], off: usize, size: usize, signed_ent: bool) -> Option<i64> {
    match (size, signed_ent) {
        (4, true) => {
            let b: [u8; 4] = img.get(off..off + 4)?.try_into().ok()?;
            Some(i64::from(i32::from_le_bytes(b)))
        }
        (1, false) => Some(i64::from(*img.get(off)?)),
        (1, true) => Some(i64::from(*img.get(off)? as i8)),
        (2, false) => {
            let b: [u8; 2] = img.get(off..off + 2)?.try_into().ok()?;
            Some(i64::from(u16::from_le_bytes(b)))
        }
        (2, true) => {
            let b: [u8; 2] = img.get(off..off + 2)?.try_into().ok()?;
            Some(i64::from(i16::from_le_bytes(b)))
        }
        _ => None,
    }
}

type LoadRecord = (Option<BTreeSet<u64>>, Option<Abs>);
type LoadMap = BTreeMap<usize, Vec<LoadRecord>>;
type ReadTablesOut = (
    BTreeMap<u64, Vec<u64>>,
    BTreeMap<u64, String>,
    BTreeMap<u64, Vec<u64>>,
);
pub type SolveResult = (BTreeMap<u64, Vec<u64>>, BTreeMap<u64, String>);

struct Unsupported(String);

struct RunState {
    states: Vec<Option<State>>,
    visits: Vec<usize>,
    loads: LoadMap,
    reached: Vec<bool>,
    work: VecDeque<usize>,
    in_work: Vec<bool>,
    steps: usize,
    done_calls: usize,
}

impl RunState {
    fn new(len: usize) -> Self {
        Self {
            states: vec![None; len],
            visits: vec![0; len],
            loads: BTreeMap::new(),
            reached: vec![false; len],
            work: VecDeque::new(),
            in_work: vec![false; len],
            steps: 0,
            done_calls: 0,
        }
    }

    fn seed_node(&mut self, k: usize) {
        let regs: [Rc<Val>; 31] = std::array::from_fn(|n| {
            Rc::new(Val::Sym {
                root: Root::Seed(k, n as u8, 64),
                chain: Vec::new(),
            })
        });
        if k < self.states.len() {
            self.states[k] = Some(State {
                regs,
                cons: BTreeMap::new(),
                flags: None,
            });
            self.visits[k] = 1;
            if !self.in_work[k] {
                self.in_work[k] = true;
                self.work.push_back(k);
            }
        }
    }
}

struct SolverFn<'a> {
    insl: &'a [Arm64Insn],
    img: &'a [u8],
    md: &'a Arm64Disasm,
    consts: bool,
    at: HashMap<u64, usize>,
    is_leader: Vec<bool>,
    calls: Vec<(u64, State)>,
    landing: BTreeMap<usize, Vec<(usize, usize)>>,
    landing_ranges: Vec<(usize, usize)>,
    reached: Vec<bool>,
    edges: BTreeMap<u64, Vec<u64>>,
}

impl<'a> SolverFn<'a> {
    fn new(insl: &'a [Arm64Insn], img: &'a [u8], md: &'a Arm64Disasm, consts: bool) -> Self {
        let mut at = HashMap::with_capacity(insl.len());
        for (k, p) in insl.iter().enumerate() {
            at.insert(p.address, k);
        }
        Self {
            insl,
            img,
            md,
            consts,
            at,
            is_leader: Vec::new(),
            calls: Vec::new(),
            landing: BTreeMap::new(),
            landing_ranges: Vec::new(),
            reached: Vec::new(),
            edges: BTreeMap::new(),
        }
    }

    #[inline]
    fn in_landing_ranges(&self, addr: usize) -> bool {
        if self.landing_ranges.is_empty() {
            return false;
        }
        let i = self.landing_ranges.partition_point(|&(lo, _)| lo <= addr);
        i > 0 && addr < self.landing_ranges[i - 1].1
    }

    fn detach(&self, st: &mut State, root: &Root, n: u8) {
        let mut to_add = Vec::new();
        for (i, v) in st.regs.iter_mut().enumerate() {
            if let Val::Sym { root: r, chain } = v.as_ref() {
                let matches_root =
                    r == root || matches!(r, Root::Narrow(inner, _, _) if inner.as_ref() == root);
                if matches_root && (i != usize::from(n) || r != root) {
                    let old = Root::Detach(Box::new(r.clone()), i as u8, 64);
                    if let Some(c) = st.cons.get(r) {
                        to_add.push((old.clone(), Rc::clone(c)));
                    }
                    *v = Rc::new(Val::Sym {
                        root: old,
                        chain: chain.clone(),
                    });
                }
            }
        }
        for (r, c) in to_add {
            st.cons.insert(r, c);
        }
        if let Some(fl) = &st.flags {
            if let Val::Sym { root: r, .. } = &fl.val {
                if r == root || matches!(r, Root::Narrow(inner, _, _) if inner.as_ref() == root) {
                    st.flags = None;
                }
            }
        }
        st.cons.retain(|r, _| {
            !(r == root || matches!(r, Root::Narrow(inner, _, _) if inner.as_ref() == root))
        });
    }

    fn fresh(&self, st: &mut State, k: usize, n: u8, w: u8) -> Val {
        let root = Root::Def(k, n, w);
        self.detach(st, &root, n);
        Val::Sym {
            root,
            chain: Vec::new(),
        }
    }

    fn trunc(&self, v: &Val) -> Option<Val> {
        match v {
            Val::Const { values, numbers } => Some(Val::Const {
                values: values.iter().map(|&x| x & M32).collect(),
                numbers: numbers.iter().map(|&x| x & M32).collect(),
            }),
            Val::Sym { root, chain } => {
                if top_bound(chain, root.width()) <= M32 {
                    Some(v.clone())
                } else {
                    let mut nc = chain.clone();
                    nc.push(Op::W);
                    Some(Val::Sym {
                        root: root.clone(),
                        chain: nc,
                    })
                }
            }
            _ => None,
        }
    }

    fn val(&self, st: &State, r: RegSpec) -> Val {
        match r {
            RegSpec::Zr => {
                if self.consts {
                    Val::zero()
                } else {
                    Val::Sym {
                        root: Root::Zero,
                        chain: Vec::new(),
                    }
                }
            }
            RegSpec::Gpr(n, w) => {
                let v = st.regs[usize::from(n)].as_ref();
                if w == 32 {
                    self.trunc(v).unwrap_or(Val::Unknown)
                } else {
                    v.clone()
                }
            }
        }
    }

    fn linked(&self, st: &mut State, k: usize, r: RegSpec) -> Val {
        if let RegSpec::Gpr(n, _) = r {
            let need_link = match st.regs[usize::from(n)].as_ref() {
                Val::Const { values, numbers } => {
                    values == numbers && values.iter().copied().max().is_some_and(|mx| mx < ENUM)
                }
                _ => false,
            };
            if need_link {
                let old_v = Rc::clone(&st.regs[usize::from(n)]);
                if let Val::Const { values, .. } = old_v.as_ref() {
                    let root = Root::ConstLink(k, n, 64);
                    self.detach(st, &root, n);
                    st.regs[usize::from(n)] = Rc::new(Val::Sym {
                        root: root.clone(),
                        chain: Vec::new(),
                    });
                    st.set_con(root, Abs::of_iter(values.iter().copied()).con());
                    if let Some(fl) = &st.flags {
                        if fl.reg == n && fl.val == *old_v {
                            st.flags = None;
                        }
                    }
                }
            }
        }
        self.val(st, r)
    }

    fn put(&self, st: &mut State, d: (u8, u8), mut v: Val) {
        let (n, w) = d;
        if w == 32 && matches!(v, Val::Const { .. } | Val::Sym { .. }) {
            if let Some(tv) = self.trunc(&v) {
                v = tv;
            }
        }
        if let Some(fl) = &st.flags {
            if fl.reg == n && !matches!(fl.val, Val::Sym { .. }) {
                st.flags = None;
            }
        }
        st.regs[usize::from(n)] = Rc::new(v);
    }

    fn apply_op(&self, st: &mut State, k: usize, d: (u8, u8), src: &Val, op: Op) {
        match src {
            Val::Const { values, numbers } => {
                let slice = [op];
                let nv = values.iter().map(|&x| apply_chain(&slice, x)).collect();
                let nn = numbers.iter().map(|&x| apply_chain(&slice, x)).collect();
                self.put(
                    st,
                    d,
                    Val::Const {
                        values: nv,
                        numbers: nn,
                    },
                );
            }
            Val::Sym { root, chain } => {
                let mut nc = chain.clone();
                nc.push(op);
                self.put(
                    st,
                    d,
                    Val::Sym {
                        root: root.clone(),
                        chain: nc,
                    },
                );
            }
            _ => {
                let f = self.fresh(st, k, d.0, d.1);
                self.put(st, d, f);
            }
        }
    }

    fn unknown(&self, st: &mut State, k: usize) {
        let p = &self.insl[k];
        for &rid in &p.regs_write {
            if let Some(RegSpec::Gpr(n, w)) = parse_reg_name(self.md.reg_name(rid)) {
                let f = self.fresh(st, k, n, w);
                self.put(st, (n, w), f);
            }
        }
    }

    fn clobber(&self, st: &mut State, k: usize) {
        for n in 0u8..19 {
            st.regs[usize::from(n)] = Rc::new(self.fresh(st, k, n, 64));
        }
        st.regs[30] = Rc::new(self.fresh(st, k, 30, 64));
        st.flags = None;
    }

    fn flag_edge(&self, st: &mut State, cond: &str, taken: bool) -> bool {
        let Some(fl) = st.flags.clone() else {
            return true;
        };
        match fl.kind {
            FlagKind::Tst => {
                if cond != "eq" && cond != "ne" {
                    return true;
                }
                let zero = (cond == "eq") == taken;
                refine(
                    st,
                    &fl.val,
                    Some(fl.reg),
                    PredKey::Tst(fl.imm, zero),
                    None,
                    fl.imm <= LOW,
                )
            }
            FlagKind::Cmp => {
                let Some((interval, c_canon)) = cond_interval(cond, fl.imm, fl.width, taken) else {
                    return true;
                };
                if let Some((lo, hi)) = interval {
                    if lo > hi {
                        return false;
                    }
                }
                refine(
                    st,
                    &fl.val,
                    Some(fl.reg),
                    PredKey::Cmp(c_canon, fl.imm, fl.width),
                    interval,
                    false,
                )
            }
        }
    }

    fn step(
        &mut self,
        st: State,
        k: usize,
        edges: &BTreeMap<usize, Vec<u64>>,
        loads: &mut LoadMap,
        record_calls: bool,
    ) -> std::result::Result<Vec<(usize, State)>, Unsupported> {
        let p = &self.insl[k];
        let m = p.mnemonic.as_str();
        let ops = &p.operands;
        let nxt = if k + 1 < self.insl.len() && self.insl[k + 1].address == p.address + 4 {
            Some(k + 1)
        } else {
            None
        };
        if TRAPS.contains(&m) || RETS.contains(&m) {
            return Ok(Vec::new());
        }
        if m == "b" {
            let tgt = ops.first().and_then(Arm64Op::imm).unwrap_or(-1) as u64;
            return Ok(self
                .at
                .get(&tgt)
                .map(|&dk| vec![(dk, st)])
                .unwrap_or_default());
        }
        if let Some(cond) = m.strip_prefix("b.") {
            if CONDS.contains(&cond) {
                let mut out = Vec::new();
                let tgt_k = ops
                    .first()
                    .and_then(Arm64Op::imm)
                    .and_then(|imm| self.at.get(&(imm as u64)).copied());
                for (taken, dest_opt) in [(true, tgt_k), (false, nxt)] {
                    let Some(dest) = dest_opt else { continue };
                    let mut s2 = st.clone();
                    if s2.flags.is_some() && !self.flag_edge(&mut s2, cond, taken) {
                        continue;
                    }
                    out.push((dest, s2));
                }
                return Ok(out);
            }
        }
        if matches!(m, "cbz" | "cbnz" | "tbz" | "tbnz") {
            let r = ops.first().and_then(|o| op_reg(self.md, o));
            let v = r.map(|rs| self.val(&st, rs)).unwrap_or(Val::Unknown);
            let tgt_k = ops
                .last()
                .and_then(Arm64Op::imm)
                .and_then(|imm| self.at.get(&(imm as u64)).copied());
            let mut out = Vec::new();
            for (taken, dest_opt) in [(true, tgt_k), (false, nxt)] {
                let Some(dest) = dest_opt else { continue };
                let mut s2 = st.clone();
                let zero = matches!(m, "cbz" | "tbz") == taken;
                let (reg_n, reg_w) = match r {
                    Some(RegSpec::Gpr(n, w)) => (Some(n), w),
                    _ => (None, 64),
                };
                let ok = if matches!(m, "cbz" | "cbnz") {
                    refine(
                        &mut s2,
                        &v,
                        reg_n,
                        PredKey::Zero(zero),
                        if zero { Some((0, 0)) } else { None },
                        false,
                    )
                } else {
                    let b = ops.get(1).and_then(Arm64Op::imm).unwrap_or(0) as u32;
                    let interval = if zero && b == u32::from(reg_w - 1) {
                        Some((0, (1u64 << b) - 1))
                    } else {
                        None
                    };
                    refine(&mut s2, &v, reg_n, PredKey::Bit(b, zero), interval, b < 12)
                };
                if ok {
                    out.push((dest, s2));
                }
            }
            return Ok(out);
        }
        if matches!(m, "bl" | "svc" | "hvc" | "smc") || BLRS.contains(&m) {
            let mut st = st;
            self.clobber(&mut st, k);
            if record_calls
                && (m == "bl" || BLRS.contains(&m))
                && self.in_landing_ranges(p.address as usize)
            {
                self.calls.push((p.address, st.clone()));
            }
            return Ok(nxt.map(|n| vec![(n, st)]).unwrap_or_default());
        }
        if BRS.contains(&m) {
            return Ok(Vec::new());
        }
        if m == "br" {
            let mut out = Vec::new();
            if let Some(ts) = edges.get(&k) {
                for &t in ts {
                    if let Some(&dk) = self.at.get(&t) {
                        out.push((dk, st.clone()));
                    }
                }
            }
            return Ok(out);
        }
        if p.is_control() {
            return Err(Unsupported(format!("{m} at {:#x}", p.address)));
        }
        let mut st = st;
        self.data(&mut st, k, loads);
        Ok(nxt.map(|n| vec![(n, st)]).unwrap_or_default())
    }

    fn data(&self, st: &mut State, k: usize, loads: &mut LoadMap) {
        let p = &self.insl[k];
        let m = p.mnemonic.as_str();
        let ops = &p.operands;
        if ops.is_empty() {
            self.unknown(st, k);
            return;
        }
        let dst = op_reg(self.md, &ops[0]);
        if matches!(m, "cmp" | "cmn" | "tst" | "subs" | "adds" | "ands") {
            let mut flags = None;
            let is_cmp_only = matches!(m, "cmp" | "cmn" | "tst");
            let a_op = if is_cmp_only { ops.first() } else { ops.get(1) };
            let r = if ops.len() >= 2 {
                a_op.and_then(|o| op_reg(self.md, o))
            } else {
                None
            };
            let want_len = if is_cmp_only { 2 } else { 3 };
            if let (Some(RegSpec::Gpr(rn, rw)), Some(last_op)) = (r, ops.last()) {
                if ops.len() == want_len {
                    if let Some(imm_i64) = op_imm(last_op) {
                        let v = if !is_cmp_only {
                            self.linked(st, k, RegSpec::Gpr(rn, rw))
                        } else {
                            self.val(st, RegSpec::Gpr(rn, rw))
                        };
                        let imm_u = imm_i64 as u64;
                        flags = Some(if matches!(m, "cmp" | "subs") {
                            FlagState {
                                kind: FlagKind::Cmp,
                                val: v.clone(),
                                imm: imm_u,
                                width: rw,
                                reg: rn,
                            }
                        } else if matches!(m, "cmn" | "adds") {
                            FlagState {
                                kind: FlagKind::Cmp,
                                val: v.clone(),
                                imm: (0u64.wrapping_sub(imm_u)) & mask_w(rw),
                                width: rw,
                                reg: rn,
                            }
                        } else {
                            FlagState {
                                kind: FlagKind::Tst,
                                val: v.clone(),
                                imm: imm_u,
                                width: rw,
                                reg: rn,
                            }
                        });
                        if !is_cmp_only {
                            if let Some(RegSpec::Gpr(dn, dw)) = dst {
                                let op = if m == "ands" {
                                    Op::And(imm_u)
                                } else if m == "adds" {
                                    Op::Add(i128::from(imm_i64), dw)
                                } else {
                                    Op::Add(-i128::from(imm_i64), dw)
                                };
                                self.apply_op(st, k, (dn, dw), &v, op);
                            }
                        }
                        st.flags = flags;
                        return;
                    }
                }
            }
            if !is_cmp_only {
                self.unknown(st, k);
            }
            st.flags = flags;
            return;
        }
        let sets = p.update_flags;
        if matches!(m, "cset" | "csetm") {
            if let Some(RegSpec::Gpr(dn, dw)) = dst {
                let mut x = BTreeSet::new();
                x.insert(0u64);
                x.insert(if m == "cset" { 1 } else { mask_w(dw) });
                if !self.consts {
                    let nv = self.fresh(st, k, dn, dw);
                    if let Val::Sym { root, .. } = &nv {
                        st.set_con(root.clone(), Abs::of_iter(x.iter().copied()).con());
                    }
                    self.put(st, (dn, dw), nv);
                } else {
                    self.put(
                        st,
                        (dn, dw),
                        Val::Const {
                            values: x.clone(),
                            numbers: x,
                        },
                    );
                }
                return;
            }
        }
        let Some(RegSpec::Gpr(dn, dw)) = dst else {
            self.unknown(st, k);
            if sets {
                st.flags = None;
            }
            return;
        };
        if matches!(m, "adrp" | "adr") {
            if let Some(imm) = ops.get(1).and_then(Arm64Op::imm) {
                let mut vals = BTreeSet::new();
                vals.insert(imm as u64);
                self.put(
                    st,
                    (dn, dw),
                    Val::Const {
                        values: vals,
                        numbers: BTreeSet::new(),
                    },
                );
                return;
            }
        }
        if m == "mov" && ops.len() == 2 {
            let op1_imm = ops[1].imm();
            let op1_reg = op_reg(self.md, &ops[1]);
            if op1_imm.is_some() || op1_reg == Some(RegSpec::Zr) {
                if !self.consts {
                    let f = self.fresh(st, k, dn, dw);
                    self.put(st, (dn, dw), f);
                    return;
                }
                let raw = op1_imm.unwrap_or(0) as u64 & mask_w(dw);
                let mut s = BTreeSet::new();
                s.insert(raw);
                self.put(
                    st,
                    (dn, dw),
                    Val::Const {
                        values: s.clone(),
                        numbers: s,
                    },
                );
                return;
            }
            if let Some(r) = op1_reg {
                if ops[1].shift.value == 0 {
                    let v = self.linked(st, k, r);
                    let nv = if matches!(v, Val::Unknown) {
                        self.fresh(st, k, dn, dw)
                    } else {
                        v
                    };
                    self.put(st, (dn, dw), nv);
                    return;
                }
            }
        }
        let src = ops.get(1).and_then(|o| op_reg(self.md, o));
        if let Some(src_r) = src {
            if !sets {
                let v = self.linked(st, k, src_r);
                if !matches!(v, Val::Unknown) {
                    if matches!(m, "add" | "sub") && ops.len() == 3 {
                        if let Some(imm) = op_imm(&ops[2]) {
                            let delta = if m == "add" {
                                i128::from(imm)
                            } else {
                                -i128::from(imm)
                            };
                            self.apply_op(st, k, (dn, dw), &v, Op::Add(delta, dw));
                            return;
                        }
                    }
                    if m == "and" && ops.len() == 3 {
                        if let Some(imm) = op_imm(&ops[2]) {
                            let iu = imm as u64;
                            let op = if iu == M32 { Op::W } else { Op::And(iu) };
                            self.apply_op(st, k, (dn, dw), &v, op);
                            return;
                        }
                    }
                    if m == "mvn" && ops.len() == 2 && ops[1].shift.value == 0 {
                        self.apply_op(st, k, (dn, dw), &v, Op::Not(dw));
                        return;
                    }
                    if matches!(m, "uxtb" | "uxth") && ops.len() == 2 {
                        let mask = if m == "uxtb" { 0xFF } else { 0xFFFF };
                        self.apply_op(st, k, (dn, dw), &v, Op::And(mask));
                        return;
                    }
                    if m == "ubfx" && ops.len() == 4 && ops[2].imm() == Some(0) {
                        if let Some(width) = ops[3].imm() {
                            let mask = if width >= 64 {
                                u64::MAX
                            } else {
                                (1u64 << width) - 1
                            };
                            self.apply_op(st, k, (dn, dw), &v, Op::And(mask));
                            return;
                        }
                    }
                    if (m == "lsr" && ops.len() == 3 && ops[2].imm().is_some())
                        || (m == "ubfx" && ops.len() == 4)
                    {
                        let s = ops[2].imm().unwrap_or(0) as u32;
                        let top = if m == "lsr" {
                            if s >= 64 {
                                0
                            } else {
                                mask_w(dw) >> s
                            }
                        } else {
                            let w_bits = ops[3].imm().unwrap_or(64) as u32;
                            if w_bits >= 64 {
                                u64::MAX
                            } else {
                                (1u64 << w_bits) - 1
                            }
                        };
                        let a = eval_val(st, &v);
                        let nv = self.fresh(st, k, dn, dw);
                        let (lo, hi) = if let (Some(a), true) = (a, m == "lsr") {
                            let lo_s = if s >= 64 { 0 } else { a.lo >> s };
                            let hi_s = if s >= 64 { 0 } else { a.hi >> s };
                            (lo_s, hi_s.min(top))
                        } else {
                            (0, top)
                        };
                        if let Val::Sym { root, .. } = &nv {
                            st.set_con(
                                root.clone(),
                                mk_con(lo, hi, BitSet4096::pattern(lo, hi), 0, M32),
                            );
                        }
                        self.put(st, (dn, dw), nv);
                        return;
                    }
                    if m == "sxtw" && ops.len() == 2 {
                        let a = eval_val(st, &v);
                        let nv = if a.is_some_and(|aa| aa.hi <= 0x7FFF_FFFF) {
                            v
                        } else {
                            self.fresh(st, k, dn, dw)
                        };
                        self.put(st, (dn, dw), nv);
                        return;
                    }
                    if matches!(m, "cinc" | "csinc") && (ops.len() == 2 || ops.len() == 3) {
                        let rb = if ops.len() == 3 {
                            op_reg(self.md, &ops[2])
                        } else {
                            Some(src_r)
                        };
                        if let Some(rb) = rb {
                            let vb = self.linked(st, k, rb);
                            let a = eval_val(st, &v);
                            let b = eval_val(st, &vb);
                            let nv = self.fresh(st, k, dn, dw);
                            if let (Some(a), Some(b)) = (a, b) {
                                if b.hi < mask_w(dw) {
                                    let b1 = Abs::new(
                                        b.lo + 1,
                                        b.hi + 1,
                                        image_bits(&b.bits, Op::Add(1, dw)),
                                    );
                                    if let Val::Sym { root, .. } = &nv {
                                        st.set_con(root.clone(), a.union(&b1).con());
                                    }
                                }
                            }
                            self.put(st, (dn, dw), nv);
                            return;
                        }
                    }
                    if m == "csel" && ops.len() == 3 {
                        if let Some(rb) = op_reg(self.md, &ops[2]) {
                            let vb = self.val(st, rb);
                            if v == vb {
                                self.put(st, (dn, dw), v);
                                return;
                            }
                            if let (
                                Val::Const {
                                    values: va,
                                    numbers: na,
                                },
                                Val::Const {
                                    values: vb_s,
                                    numbers: nb,
                                },
                            ) = (&v, &vb)
                            {
                                let union_v: BTreeSet<u64> = va.union(vb_s).copied().collect();
                                if union_v.len() <= MAXC {
                                    let union_n: BTreeSet<u64> = na.union(nb).copied().collect();
                                    self.put(
                                        st,
                                        (dn, dw),
                                        Val::Const {
                                            values: union_v,
                                            numbers: union_n,
                                        },
                                    );
                                    return;
                                }
                            }
                            let a = eval_val(st, &v);
                            let b = eval_val(st, &vb);
                            let nv = self.fresh(st, k, dn, dw);
                            if let (Some(a), Some(b)) = (a, b) {
                                if let Val::Sym { root, .. } = &nv {
                                    st.set_con(root.clone(), a.union(&b).con());
                                }
                            }
                            self.put(st, (dn, dw), nv);
                            return;
                        }
                    }
                }
            }
        }
        if let Some((size, signed_ent)) = table_load_info(m) {
            if ops.len() == 2 {
                if let Arm64OpKind::Mem(mo) = ops[1].kind {
                    if mo.index != 0 && mo.disp == 0 {
                        let scale = size.trailing_zeros();
                        let b = parse_reg_name(self.md.reg_name(mo.base));
                        let idx_r = parse_reg_name(self.md.reg_name(mo.index));
                        if let (Some(RegSpec::Gpr(bn, _)), Some(RegSpec::Gpr(in_n, in_w))) =
                            (b, idx_r)
                        {
                            if ops[1].shift.value == scale
                                && matches!(
                                    ops[1].ext,
                                    Arm64Ext::Invalid
                                        | Arm64Ext::Uxtw
                                        | Arm64Ext::Sxtw
                                        | Arm64Ext::Uxtx
                                        | Arm64Ext::Sxtx
                                )
                            {
                                let bv = &st.regs[usize::from(bn)];
                                let iv = self.val(st, RegSpec::Gpr(in_n, in_w));
                                let mut ia = if matches!(iv, Val::Const { .. } | Val::Sym { .. }) {
                                    eval_val(st, &iv)
                                } else {
                                    None
                                };
                                if let Some(aa) = ia {
                                    if matches!(ops[1].ext, Arm64Ext::Sxtw | Arm64Ext::Sxtx) {
                                        let lim = if ops[1].ext == Arm64Ext::Sxtw {
                                            0x7FFF_FFFF
                                        } else {
                                            M64 >> 1
                                        };
                                        if aa.hi > lim {
                                            ia = None;
                                        }
                                    }
                                }
                                let b_addrs = if matches!(bv.as_ref(), Val::Const { .. }) {
                                    Some(bv.addresses())
                                } else {
                                    None
                                };
                                loads.entry(k).or_default().push((b_addrs, ia));
                                let root = Root::Entry(k, dn, dw);
                                self.detach(st, &root, dn);
                                if !signed_ent {
                                    let top = (1u64 << (8 * size)) - 1;
                                    st.set_con(
                                        root.clone(),
                                        mk_con(0, top, BitSet4096::FULL, 0, M32),
                                    );
                                }
                                self.put(
                                    st,
                                    (dn, dw),
                                    Val::Sym {
                                        root,
                                        chain: Vec::new(),
                                    },
                                );
                                return;
                            }
                        }
                    }
                }
            }
        }
        if m == "add" && ops.len() == 3 && dw == 64 {
            if let (Some(RegSpec::Gpr(an, 64)), Some(RegSpec::Gpr(bn, 64))) =
                (op_reg(self.md, &ops[1]), op_reg(self.md, &ops[2]))
            {
                if matches!(
                    ops[2].ext,
                    Arm64Ext::Invalid | Arm64Ext::Uxtx | Arm64Ext::Sxtx
                ) && (ops[2].shift.raw_type == 0 || ops[2].shift.is_lsl)
                {
                    let va = st.regs[usize::from(an)].as_ref();
                    let vb = st.regs[usize::from(bn)].as_ref();
                    let sh = ops[2].shift.value;
                    if let Val::Sym {
                        root: Root::Entry(kl, _, _),
                        chain,
                    } = vb
                    {
                        if chain.is_empty() && matches!(va, Val::Const { .. }) {
                            let bases = va.addresses();
                            self.put(
                                st,
                                (dn, dw),
                                Val::TableTarget {
                                    load_k: *kl,
                                    bases,
                                    shift: sh,
                                },
                            );
                            return;
                        }
                    }
                    if let Val::Sym {
                        root: Root::Entry(kl, _, _),
                        chain,
                    } = va
                    {
                        if chain.is_empty() && matches!(vb, Val::Const { .. }) && sh == 0 {
                            let bases = vb.addresses();
                            self.put(
                                st,
                                (dn, dw),
                                Val::TableTarget {
                                    load_k: *kl,
                                    bases,
                                    shift: 0,
                                },
                            );
                            return;
                        }
                    }
                }
            }
        }
        self.unknown(st, k);
        if sets {
            st.flags = None;
        }
    }

    fn join(&self, a: &State, b: &State, k: i64, visits: usize) -> State {
        let unk = Rc::new(Val::Unknown);
        let mut regs: [Rc<Val>; 31] = std::array::from_fn(|_| Rc::clone(&unk));
        let mut cons: BTreeMap<Root, Rc<Constraint>> = BTreeMap::new();
        let widen = visits > WIDEN;
        let mut phis: Vec<Root> = Vec::new();
        let mut pairs: Vec<((&Root, &Root), Root)> = Vec::new();
        let mut assigned = [false; 31];

        for i in 0..31usize {
            let x_rc = &a.regs[i];
            let y_rc = &b.regs[i];
            let x = x_rc.as_ref();
            let y = y_rc.as_ref();
            if Rc::ptr_eq(x_rc, y_rc) || x == y {
                regs[i] = Rc::clone(x_rc);
                if let Val::Sym { root: r, .. } = x {
                    let ca = a.cons.get(r);
                    let cb = b.cons.get(r);
                    match (ca, cb) {
                        (None, None) => {}
                        (Some(p), Some(q)) if Rc::ptr_eq(p, q) || **p == **q => {
                            cons.insert(r.clone(), Rc::clone(p));
                        }
                        _ => {
                            let ca_eff = ca.map(|c| **c).unwrap_or_else(|| r.default_con());
                            let cb_eff = cb.map(|c| **c).unwrap_or_else(|| r.default_con());
                            let mut c = cunion(&ca_eff, &cb_eff);
                            if widen {
                                c = widen_con(&ca_eff, &c, r);
                            }
                            if c != r.default_con() {
                                cons.insert(r.clone(), Rc::new(c));
                            }
                        }
                    }
                }
                continue;
            }
            if let (
                Val::Const {
                    values: vx,
                    numbers: nx,
                },
                Val::Const {
                    values: vy,
                    numbers: ny,
                },
            ) = (x, y)
            {
                let uv: BTreeSet<u64> = vx.union(vy).copied().collect();
                if uv.len() <= MAXC && !(widen && !vy.is_subset(vx)) {
                    let un: BTreeSet<u64> = nx.union(ny).copied().collect();
                    regs[i] = Rc::new(Val::Const {
                        values: uv,
                        numbers: un,
                    });
                    continue;
                }
            }
            if let (
                Val::Sym {
                    root: rx,
                    chain: cx,
                },
                Val::Sym {
                    root: ry,
                    chain: cy,
                },
            ) = (x, y)
            {
                if cx == cy {
                    let root = if let Some((_, existing)) =
                        pairs.iter().find(|((px, py), _)| *px == rx && *py == ry)
                    {
                        existing.clone()
                    } else {
                        let w = rx.width().max(ry.width());
                        let root = Root::Phi(k, i as u8, w);
                        pairs.push(((rx, ry), root.clone()));
                        phis.push(root.clone());
                        let mut c = cunion(&a.con(rx), &b.con(ry));
                        if widen && rx == &root {
                            c = widen_con(&a.con(&root), &c, &root);
                        }
                        if c != root.default_con() {
                            cons.insert(root.clone(), Rc::new(c));
                        }
                        root
                    };
                    regs[i] = Rc::new(Val::Sym {
                        root,
                        chain: cx.clone(),
                    });
                    assigned[i] = true;
                    continue;
                }
            }
            if let Val::Sym {
                root: rx,
                chain: cx,
            } = x
            {
                if cx.is_empty()
                    && matches!(rx, Root::Phi(pk, pr, 64) if *pk == k && *pr == i as u8)
                    && !a.cons.contains_key(rx)
                {
                    phis.push(rx.clone());
                    assigned[i] = true;
                    regs[i] = Rc::clone(x_rc);
                    continue;
                }
            }
            let ea = eval_val(a, x);
            let eb = eval_val(b, y);
            let w = if let (Some(aa), Some(bb)) = (ea, eb) {
                if aa.hi.max(bb.hi) <= M32 {
                    32
                } else {
                    64
                }
            } else {
                64
            };
            let root = Root::Phi(k, i as u8, w);
            phis.push(root.clone());
            assigned[i] = true;
            // Reuse `a.regs[i]`'s `Rc<Val>` when it already holds the exact same empty-chain Phi.
            if let Val::Sym {
                root: rx,
                chain: cx,
            } = x
            {
                if rx == &root && cx.is_empty() {
                    regs[i] = Rc::clone(x_rc);
                } else {
                    regs[i] = Rc::new(Val::Sym {
                        root: root.clone(),
                        chain: Vec::new(),
                    });
                }
            } else {
                regs[i] = Rc::new(Val::Sym {
                    root: root.clone(),
                    chain: Vec::new(),
                });
            }
            if let (Some(aa), Some(bb)) = (ea, eb) {
                let mut c = aa.union(&bb).con();
                if widen {
                    if let Val::Sym {
                        root: rx,
                        chain: cx,
                    } = x
                    {
                        if rx == &root && cx.is_empty() {
                            c = widen_con(&a.con(&root), &c, &root);
                        }
                    }
                }
                if c != root.default_con() {
                    cons.insert(root, Rc::new(c));
                }
            }
        }

        if !phis.is_empty() {
            let mut extra_cons: Vec<(Root, Rc<Constraint>)> = Vec::new();
            for i in 0..31usize {
                if !assigned[i] {
                    if let Val::Sym { root: r, chain } = regs[i].as_ref() {
                        if phis.contains(r) {
                            let phi_reg = match r {
                                Root::Phi(_, pr, _) => *pr,
                                _ => 0,
                            };
                            let old = Root::DetachPhi(k, phi_reg, i as u8, 64);
                            if let Some(c) = cons.get(r) {
                                extra_cons.push((old.clone(), Rc::clone(c)));
                            }
                            regs[i] = Rc::new(Val::Sym {
                                root: old,
                                chain: chain.clone(),
                            });
                        }
                    }
                }
            }
            for (r, c) in extra_cons {
                cons.insert(r, c);
            }
        }

        let flags = if a.flags == b.flags {
            match &a.flags {
                Some(fl) => {
                    if let Val::Sym { root, .. } = &fl.val {
                        if phis.contains(root) {
                            None
                        } else {
                            Some(fl.clone())
                        }
                    } else {
                        Some(fl.clone())
                    }
                }
                None => None,
            }
        } else {
            None
        };
        let mut st = State { regs, cons, flags };
        st.tidy();
        st
    }

    fn run_incremental(
        &mut self,
        rs: &mut RunState,
        edges: &BTreeMap<usize, Vec<u64>>,
    ) -> std::result::Result<(), Unsupported> {
        loop {
            if rs.work.is_empty() {
                if rs.done_calls == self.calls.len() {
                    break;
                }
                rs.done_calls = self.calls.len();
                let landing_keys: Vec<(usize, Vec<(usize, usize)>)> =
                    self.landing.iter().map(|(&k, r)| (k, r.clone())).collect();
                for (k, ranges) in landing_keys {
                    let after: Vec<&State> = self
                        .calls
                        .iter()
                        .filter_map(|(a, c)| {
                            let au = *a as usize;
                            if ranges.iter().any(|&(lo, hi)| lo <= au && au < hi) {
                                Some(c)
                            } else {
                                None
                            }
                        })
                        .collect();
                    if after.is_empty() {
                        continue;
                    }
                    let mut land = after[0].clone();
                    for c in &after[1..] {
                        land = self.join(&land, c, -1, 1);
                    }
                    land.tidy();
                    let next_vis = rs.visits[k] + 1;
                    let changed = match &rs.states[k] {
                        None => {
                            rs.states[k] = Some(land);
                            true
                        }
                        Some(old) => {
                            let new = self.join(old, &land, k as i64, next_vis);
                            if new != *old {
                                rs.states[k] = Some(new);
                                true
                            } else {
                                false
                            }
                        }
                    };
                    if changed {
                        rs.visits[k] = next_vis;
                        if k < rs.in_work.len() && !rs.in_work[k] {
                            rs.in_work[k] = true;
                            rs.work.push_back(k);
                        }
                    }
                }
                if rs.work.is_empty() {
                    break;
                }
            }
            while let Some(mut k) = rs.work.pop_front() {
                if k < rs.in_work.len() {
                    rs.in_work[k] = false;
                }
                let Some(mut st) = rs.states[k].clone() else {
                    continue;
                };
                loop {
                    rs.steps += 1;
                    if k < rs.reached.len() {
                        rs.reached[k] = true;
                    }
                    if rs.steps > STEPS {
                        return Err(Unsupported("no fixpoint".to_owned()));
                    }
                    let succ = self.step(st, k, edges, &mut rs.loads, true)?;
                    if succ.len() == 1
                        && succ[0].0 == k + 1
                        && !self.is_leader.get(k + 1).copied().unwrap_or(false)
                        && rs.states.get(k + 1).is_none_or(Option::is_none)
                    {
                        k += 1;
                        st = succ
                            .into_iter()
                            .next()
                            .map_or_else(|| unreachable!(), |x| x.1);
                        continue;
                    }
                    for (dest, mut s2) in succ {
                        s2.tidy();
                        if dest >= rs.states.len() {
                            continue;
                        }
                        if let Some(old) = &rs.states[dest] {
                            rs.visits[dest] += 1;
                            let next_vis = rs.visits[dest];
                            if *old == s2 {
                                continue;
                            }
                            let new = self.join(old, &s2, dest as i64, next_vis);
                            if new != *old {
                                rs.states[dest] = Some(new);
                                if !rs.in_work[dest] {
                                    rs.in_work[dest] = true;
                                    rs.work.push_back(dest);
                                }
                            }
                        } else {
                            rs.states[dest] = Some(s2);
                            rs.visits[dest] = 1;
                            if !rs.in_work[dest] {
                                rs.in_work[dest] = true;
                                rs.work.push_back(dest);
                            }
                        }
                    }
                    break;
                }
            }
        }
        self.reached = rs.reached.clone();
        Ok(())
    }

    fn starts(&self) -> BTreeSet<usize> {
        let mut out = BTreeSet::new();
        for (k, p) in self.insl.iter().enumerate() {
            if self.reached.get(k).copied().unwrap_or(false)
                || k == 0
                || matches!(p.mnemonic.as_str(), "nop" | "udf")
            {
                continue;
            }
            let mut j = (k as isize) - 1;
            while j >= 0
                && self.insl[j as usize].mnemonic == "udf"
                && self.insl[(j + 1) as usize].address == self.insl[j as usize].address + 4
            {
                j -= 1;
            }
            let padded = j < (k as isize) - 1 || self.insl[k - 1].address + 4 != p.address;
            if padded {
                let ok = if j < 0 {
                    true
                } else {
                    let m = self.insl[j as usize].mnemonic.as_str();
                    matches!(m, "b" | "br")
                        || RETS.contains(&m)
                        || BRS.contains(&m)
                        || TRAPS.contains(&m)
                        || self.insl[j as usize].address + 4 != self.insl[(j + 1) as usize].address
                };
                if ok {
                    out.insert(k);
                }
            }
        }
        out
    }

    fn read_tables(&mut self, states: &[Option<State>], loads: &LoadMap) -> ReadTablesOut {
        let mut values: BTreeMap<usize, Vec<Val>> = BTreeMap::new();
        let empty_edges = BTreeMap::new();
        let mut dummy_loads = BTreeMap::new();

        for (k0, st0_opt) in states.iter().enumerate() {
            let Some(st0) = st0_opt else { continue };
            let mut st = st0.clone();
            let mut k = k0;
            loop {
                let p = &self.insl[k];
                if p.mnemonic == "br" {
                    let r = p.operands.first().and_then(|o| op_reg(self.md, o));
                    let v = match r {
                        Some(RegSpec::Gpr(n, _)) => st.regs[usize::from(n)].as_ref().clone(),
                        _ => Val::Unknown,
                    };
                    values.entry(k).or_default().push(v);
                    break;
                }
                let Ok(succ) = self.step(st, k, &empty_edges, &mut dummy_loads, false) else {
                    break;
                };
                if succ.len() == 1
                    && succ[0].0 == k + 1
                    && !self.is_leader.get(k + 1).copied().unwrap_or(false)
                    && states.get(k + 1).is_none_or(Option::is_none)
                {
                    k += 1;
                    st = succ
                        .into_iter()
                        .next()
                        .map_or_else(|| unreachable!(), |x| x.1);
                    continue;
                }
                break;
            }
        }

        let mut found = BTreeMap::new();
        let mut failed = BTreeMap::new();
        let mut spread = BTreeMap::new();

        for (k, vs) in values {
            let a = self.insl[k].address;
            let all_t = vs.iter().all(|v| matches!(v, Val::TableTarget { .. }));
            if !all_t {
                let any_t = vs.iter().any(|v| matches!(v, Val::TableTarget { .. }));
                failed.insert(
                    a,
                    if any_t {
                        "a table target joined with another value".to_owned()
                    } else {
                        "not a table".to_owned()
                    },
                );
                continue;
            }
            let mut ks: BTreeSet<(usize, u32)> = BTreeSet::new();
            let mut cs: BTreeSet<u64> = BTreeSet::new();
            for v in &vs {
                if let Val::TableTarget {
                    load_k,
                    bases,
                    shift,
                } = v
                {
                    ks.insert((*load_k, *shift));
                    cs.extend(bases.iter().copied());
                }
            }
            if ks.len() != 1 {
                failed.insert(a, "more than one table load reaches the br".to_owned());
                continue;
            }
            let Some(&(kl, sh)) = ks.iter().next() else {
                continue;
            };
            let recs = loads.get(&kl).map(Vec::as_slice).unwrap_or(&[]);
            match self.resolve_table(kl, &cs, sh, recs) {
                Ok(targets) => {
                    found.insert(a, targets);
                }
                Err(why) => {
                    failed.insert(a, why);
                    if let Some((size, signed_ent)) = table_load_info(&self.insl[kl].mnemonic) {
                        if size <= 2 && !signed_ent && sh == 2 && cs.len() == 1 {
                            if let (Some(&c), Some(last)) = (cs.iter().next(), self.insl.last()) {
                                let max_entries = 1u64 << (8 * size);
                                let span = if last.address + 4 >= c {
                                    (last.address + 4 - c) / 4 + 1
                                } else {
                                    0
                                };
                                let count = max_entries.min(span);
                                let mut ts = Vec::new();
                                for e in 0..count {
                                    let tgt = c + 4 * e;
                                    if self.at.contains_key(&tgt) {
                                        ts.push(tgt);
                                    }
                                }
                                spread.insert(a, ts);
                            }
                        }
                    }
                }
            }
        }
        (found, failed, spread)
    }

    fn resolve_table(
        &self,
        kl: usize,
        cs: &BTreeSet<u64>,
        sh: u32,
        recs: &[(Option<BTreeSet<u64>>, Option<Abs>)],
    ) -> std::result::Result<Vec<u64>, String> {
        if recs.is_empty() {
            return Err("the table load is not reached".to_owned());
        }
        let (size, signed_ent) = table_load_info(&self.insl[kl].mnemonic)
            .ok_or_else(|| "not a table load".to_owned())?;
        let mut bases = BTreeSet::new();
        let mut idx: Option<Abs> = None;
        for (b_opt, a_opt) in recs {
            let Some(b) = b_opt else {
                return Err("the table base is not a constant".to_owned());
            };
            let Some(a) = a_opt else {
                return Err("the index is not bounded".to_owned());
            };
            bases.extend(b.iter().copied());
            idx = Some(match idx {
                None => *a,
                Some(prev) => prev.union(a),
            });
        }
        let Some(idx) = idx else {
            return Err("the table load is not reached".to_owned());
        };
        if idx.empty() {
            return Err("no index reaches the load".to_owned());
        }
        let n = idx.hi.saturating_add(1);
        if n > MAXN {
            return Err(format!("the index reaches {:#x}", idx.hi));
        }
        let valid_bases: BTreeSet<u64> = bases
            .into_iter()
            .filter(|&b| {
                b.checked_add((size as u64).saturating_mul(n))
                    .is_some_and(|e| e <= self.img.len() as u64)
            })
            .collect();
        if valid_bases.len() != 1 || cs.len() != 1 {
            return Err(format!(
                "{} table bases and {} target bases",
                valid_bases.len(),
                cs.len()
            ));
        }
        let Some(&tb) = valid_bases.iter().next() else {
            return Err("no table base".to_owned());
        };
        let Some(&c) = cs.iter().next() else {
            return Err("no target base".to_owned());
        };
        let mut targets = Vec::with_capacity(n as usize);
        let mut all_ok = true;
        for i in 0..n {
            let Some(ent) =
                read_table_entry(self.img, tb as usize + size * i as usize, size, signed_ent)
            else {
                all_ok = false;
                break;
            };
            let t = (c as i64).wrapping_add(ent.wrapping_shl(sh)) as u64;
            if !self.at.contains_key(&t) {
                all_ok = false;
            }
            targets.push(t);
        }
        if all_ok {
            return Ok(targets);
        }
        let Some(reach) = idx.members() else {
            return Err("a target is not an instruction of the function".to_owned());
        };
        let mut sparse = Vec::with_capacity(reach.len());
        for i in reach {
            let Some(ent) =
                read_table_entry(self.img, tb as usize + size * i as usize, size, signed_ent)
            else {
                return Err("a target is not an instruction of the function".to_owned());
            };
            let t = (c as i64).wrapping_add(ent.wrapping_shl(sh)) as u64;
            if !self.at.contains_key(&t) {
                return Err("a target is not an instruction of the function".to_owned());
            }
            sparse.push(t);
        }
        Ok(sparse)
    }

    fn solve(
        &mut self,
        entries: &[u64],
        outside: &[u64],
        fixed: &BTreeMap<u64, Vec<u64>>,
        landing: &BTreeMap<usize, Vec<(usize, usize)>>,
        unwound: bool,
    ) -> std::result::Result<SolveResult, Unsupported> {
        self.landing.clear();
        let mut raw_ranges: Vec<(usize, usize)> = Vec::new();
        for (&a, r) in landing {
            if let Some(&k) = self.at.get(&(a as u64)) {
                self.landing.insert(k, r.clone());
                raw_ranges.extend(r.iter().copied());
            }
        }
        raw_ranges.sort_unstable();
        self.landing_ranges.clear();
        for (lo, hi) in raw_ranges {
            if lo >= hi {
                continue;
            }
            if let Some(last) = self.landing_ranges.last_mut() {
                if lo <= last.1 {
                    last.1 = last.1.max(hi);
                    continue;
                }
            }
            self.landing_ranges.push((lo, hi));
        }
        let mut direct = BTreeSet::new();
        let mut calls = BTreeSet::new();
        for p in self.insl {
            let m = p.mnemonic.as_str();
            if matches!(m, "b" | "cbz" | "cbnz" | "tbz" | "tbnz") || m.starts_with("b.") {
                if let Some(imm) = p.last_imm() {
                    if let Some(&k) = self.at.get(&(imm as u64)) {
                        direct.insert(k);
                    }
                }
            }
            if m == "bl" {
                if let Some(imm) = p.operands.first().and_then(Arm64Op::imm) {
                    if let Some(&k) = self.at.get(&(imm as u64)) {
                        calls.insert(k);
                    }
                }
            }
        }
        let mut seeds = BTreeSet::new();
        seeds.insert(0);
        seeds.extend(calls);
        for &a in entries.iter().chain(outside.iter()) {
            if let Some(&k) = self.at.get(&a) {
                seeds.insert(k);
            }
        }
        let mut edges: BTreeMap<usize, Vec<u64>> = BTreeMap::new();
        for (&a, ts) in fixed {
            if let Some(&k) = self.at.get(&a) {
                let mut s = ts.clone();
                s.sort_unstable();
                s.dedup();
                edges.insert(k, s);
            }
        }
        self.edges.clear();

        let mut rs_opt: Option<RunState> = None;
        let mut pending_seeds: BTreeSet<usize> = BTreeSet::new();

        for _ in 0..OUTER {
            let rs = match rs_opt.as_mut() {
                None => {
                    let mut is_leader = vec![false; self.insl.len()];
                    for &k in direct.iter().chain(seeds.iter()).chain(self.landing.keys()) {
                        if k < is_leader.len() {
                            is_leader[k] = true;
                        }
                    }
                    for ts in edges.values() {
                        for &t in ts {
                            if let Some(&k) = self.at.get(&t) {
                                if k < is_leader.len() {
                                    is_leader[k] = true;
                                }
                            }
                        }
                    }
                    self.is_leader = is_leader;
                    self.calls.clear();
                    let mut fresh = RunState::new(self.insl.len());
                    for &k in &seeds {
                        fresh.seed_node(k);
                    }
                    rs_opt.insert(fresh)
                }
                Some(existing) => {
                    for &k in &pending_seeds {
                        if k < self.is_leader.len() {
                            self.is_leader[k] = true;
                        }
                        existing.seed_node(k);
                    }
                    pending_seeds.clear();
                    existing
                }
            };

            self.run_incremental(rs, &edges)?;
            let (found, failed, spread) = self.read_tables(&rs.states, &rs.loads);
            let mut new_edges = edges.clone();
            for (a, ts) in found.iter().chain(spread.iter()) {
                if let Some(&k) = self.at.get(a) {
                    let entry = new_edges.entry(k).or_default();
                    entry.extend(ts.iter().copied());
                    entry.sort_unstable();
                    entry.dedup();
                }
            }
            if new_edges == edges {
                let more: BTreeSet<usize> = if unwound {
                    BTreeSet::new()
                } else {
                    self.starts().difference(&seeds).copied().collect()
                };
                if more.is_empty() {
                    self.edges = edges
                        .into_iter()
                        .map(|(k, ts)| (self.insl[k].address, ts))
                        .collect();
                    return Ok((found, failed));
                }
                seeds.extend(more.iter().copied());
                pending_seeds = more;
                continue;
            }
            edges = new_edges;
            rs_opt = None;
            pending_seeds.clear();
        }
        self.edges = edges
            .into_iter()
            .map(|(k, ts)| (self.insl[k].address, ts))
            .collect();
        let failed = self
            .insl
            .iter()
            .filter(|p| p.mnemonic == "br")
            .map(|p| (p.address, "tables kept changing".to_owned()))
            .collect();
        Ok((BTreeMap::new(), failed))
    }
}

/// Prove offset jump tables for function `insl` over its control flow.
/// Returns `(found, failed)` maps keyed by `br` instruction address.
pub fn solve(
    insl: &[Arm64Insn],
    img: &[u8],
    md: &Arm64Disasm,
    entries: &[u64],
    outside: &[u64],
    landing: &BTreeMap<usize, Vec<(usize, usize)>>,
    unwound: bool,
) -> (BTreeMap<u64, Vec<u64>>, BTreeMap<u64, String>) {
    if insl.is_empty() {
        return (BTreeMap::new(), BTreeMap::new());
    }
    let x18: BTreeSet<u64> = insl
        .iter()
        .filter(|p| p.mnemonic == "br" && p.op_str == "x18")
        .map(|p| p.address)
        .collect();
    let mut edges: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    let mut last_found = BTreeMap::new();
    let mut last_failed = BTreeMap::new();
    let mut last_guarded = BTreeMap::new();

    for _ in 0..OUTER {
        let mut full = SolverFn::new(insl, img, md, true);
        let (found, failed) = match full.solve(entries, outside, &edges, landing, unwound) {
            Ok(v) => v,
            Err(Unsupported(msg)) => {
                let fail_all = insl
                    .iter()
                    .filter(|p| p.mnemonic == "br")
                    .map(|p| (p.address, msg.clone()))
                    .collect();
                return (BTreeMap::new(), fail_all);
            }
        };
        let mut used = edges.clone();
        for (a, ts) in &full.edges {
            let e = used.entry(*a).or_default();
            e.extend(ts.iter().copied());
            e.sort_unstable();
            e.dedup();
        }
        let mut guard = SolverFn::new(insl, img, md, false);
        let (guarded, _) = match guard.solve(entries, outside, &used, landing, unwound) {
            Ok(v) => v,
            Err(Unsupported(msg)) => {
                let fail_all = insl
                    .iter()
                    .filter(|p| p.mnemonic == "br")
                    .map(|p| (p.address, msg.clone()))
                    .collect();
                return (BTreeMap::new(), fail_all);
            }
        };
        let mut new_edges = used.clone();
        for (a, ts) in &guarded {
            let e = new_edges.entry(*a).or_default();
            e.extend(ts.iter().copied());
            e.sort_unstable();
            e.dedup();
        }
        last_found = found;
        last_failed = failed;
        last_guarded = guarded;
        if new_edges == used {
            break;
        }
        edges = new_edges;
    }

    for a in x18 {
        if let Some(ts) = last_guarded.remove(&a) {
            last_found.insert(a, ts);
            last_failed.remove(&a);
        }
    }
    (last_found, last_failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asm;

    #[test]
    fn solve_basic_compare_and_b_hi() {
        let table = 0x4000usize;
        let mut img = vec![0u8; 0x6000];
        let targets: [u64; 5] = [36, 40, 44, 48, 52];
        for (i, &t) in targets.iter().enumerate() {
            let rel = (t as i32) - (table as i32);
            img[table + 4 * i..table + 4 * i + 4].copy_from_slice(&rel.to_le_bytes());
        }
        img[table + 20..table + 24].copy_from_slice(&0x1000i32.to_le_bytes());
        let words: Vec<u32> = vec![
            asm::adrp(4, 0, table as i64)
                .ok()
                .unwrap_or_else(|| unreachable!()),
            asm::addi(4, 4, (table & 0xFFF) as u32, 0),
            0xB940_0BE0 | 18,                         // ldr w18, [sp, #8]
            0x7100_001F | (4 << 10) | (18 << 5),      // cmp w18, #4
            0x5400_0008 | (((56 - 16) >> 2) << 5),    // b.hi 56
            0xB8A0_7800 | (18 << 16) | (4 << 5) | 18, // ldrsw x18, [x4, x18, lsl #2]
            asm::addr(18, 18, 4),
            asm::br(18),
            0xD65F_03C0,
            0xD65F_03C0,
            0xD65F_03C0,
            0xD65F_03C0,
            0xD65F_03C0,
            0xD65F_03C0,
        ];
        let mut md = Arm64Disasm::new(true)
            .ok()
            .unwrap_or_else(|| unreachable!());
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let insl = md.disasm_strict(&code, 0);
        let (found, _) = solve(&insl, &img, &md, &[], &[], &BTreeMap::new(), true);
        assert_eq!(found.get(&28).map(Vec::as_slice), Some(targets.as_slice()));
    }
}
