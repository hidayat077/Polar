//! Reusable per-thread scratch buffers (`SpvScratch`) and Cooper-Harvey-Kennedy dominator tree.
//!
//! Avoids repeated heap allocations when processing thousands of SPIR-V modules across
//! worker threads, while capping retained capacity so an occasional giant shader never
//! pins large buffers on 8 GB Android devices.

use crate::ir::InsSpan;

/// Retained per-ID vector cap between modules (~256K IDs ≈ ~6 MiB max retained per thread).
const SCRATCH_RETAIN_MAX_IDS: usize = 262_144;

/// Linked-list node for loads of a `Function` variable during `promote_locals`.
#[derive(Debug, Clone, Copy, Default)]
pub struct LoadNode {
    pub blk: u32,
    pub idx: u32,
    pub res: u32,
    pub next: i32,
}

/// Directed CFG edge `(from, to)` between dense block indices (or raw label IDs before resolution).
#[derive(Debug, Clone, Copy, Default)]
pub struct CfgEdge {
    pub from: u32,
    pub to: u32,
}

/// Operand use reference for `integer_only_inputs_bytes`.
#[derive(Debug, Clone, Copy, Default)]
pub struct UseRef {
    pub ins_idx: u32,
    pub op_pos: u16,
}

/// Function span `[start..=end]` in an instruction slice.
#[derive(Debug, Clone, Copy, Default)]
pub struct FnSpan {
    pub start: u32,
    pub end: u32,
}

/// Compact O(blocks) dominator tree (Cooper, Harvey & Kennedy) matching
/// `vk_android_spv.py::_dominance` and `dmsh_spv.c::build_dominance`.
#[derive(Debug, Clone, Default)]
pub struct DomTree {
    pub nblks: u32,
    /// Maps dense block index `0..nblks` -> postorder number, or `-1` if unreachable from roots.
    pub blk_to_num: Vec<i32>,
    pub pre: Vec<u32>,
    pub out: Vec<u32>,
}

impl DomTree {
    /// Returns `true` if block `a_blk` dominates block `b_blk`.
    ///
    /// Matches the maximal fixed point: an unreachable block (`blk_to_num[b] < 0`) is dominated
    /// by every block.
    #[inline]
    pub fn dominates(&self, a_blk: u32, b_blk: u32) -> bool {
        if self.nblks <= 1 {
            return true;
        }
        let nb = self.blk_to_num[b_blk as usize];
        if nb < 0 {
            return true;
        }
        let na = self.blk_to_num[a_blk as usize];
        if na < 0 {
            return false;
        }
        let na = na as usize;
        let nb = nb as usize;
        self.pre[na] <= self.pre[nb] && self.out[nb] <= self.out[na]
    }
}

/// Reusable scratch buffers for Cooper-Harvey-Kennedy dominance construction.
#[derive(Debug, Default)]
pub struct DomScratch {
    pred_cnt: Vec<u32>,
    succ_cnt: Vec<u32>,
    pred_off: Vec<u32>,
    succ_off: Vec<u32>,
    preds: Vec<u32>,
    succs: Vec<u32>,
    cur: Vec<u32>,
    seen: Vec<u8>,
    stack_node: Vec<u32>,
    stack_done: Vec<u8>,
    post: Vec<u32>,
    num_idom: Vec<i32>,
    kid_cnt: Vec<u32>,
    kid_off: Vec<u32>,
    kids: Vec<u32>,
    roots: Vec<u32>,
    order: Vec<u32>,
}

impl DomScratch {
    /// Build dominator tree for `nblks` dense blocks `[0..nblks)` with directed `edges`.
    pub fn build(&mut self, dom: &mut DomTree, nblks: u32, edges: &[CfgEdge]) {
        dom.nblks = nblks;
        dom.blk_to_num.clear();
        dom.pre.clear();
        dom.out.clear();
        if nblks <= 1 {
            return;
        }
        let n = nblks as usize;
        let top = nblks;

        self.pred_cnt.clear();
        self.pred_cnt.resize(n, 0);
        self.succ_cnt.clear();
        self.succ_cnt.resize(n, 0);
        for e in edges {
            self.succ_cnt[e.from as usize] += 1;
            self.pred_cnt[e.to as usize] += 1;
        }

        self.pred_off.clear();
        self.pred_off.resize(n + 1, 0);
        self.succ_off.clear();
        self.succ_off.resize(n + 1, 0);
        for b in 0..n {
            self.pred_off[b + 1] = self.pred_off[b] + self.pred_cnt[b];
            self.succ_off[b + 1] = self.succ_off[b] + self.succ_cnt[b];
        }

        self.preds.clear();
        self.preds.resize(edges.len(), 0);
        self.succs.clear();
        self.succs.resize(edges.len(), 0);
        self.cur.clear();
        self.cur.extend_from_slice(&self.pred_off[..n]);
        for e in edges {
            let slot = &mut self.cur[e.to as usize];
            self.preds[*slot as usize] = e.from;
            *slot += 1;
        }
        self.cur.clear();
        self.cur.extend_from_slice(&self.succ_off[..n]);
        for e in edges {
            let slot = &mut self.cur[e.from as usize];
            self.succs[*slot as usize] = e.to;
            *slot += 1;
        }

        // roots = [0] + [b for b in 1..nblks if pred_cnt[b] == 0]
        self.roots.clear();
        self.roots.push(0);
        for b in 1..n {
            if self.pred_cnt[b] == 0 {
                self.roots.push(b as u32);
            }
        }

        // Iterative post-order DFS from roots.
        self.seen.clear();
        self.seen.resize(n, 0);
        self.post.clear();
        self.stack_node.clear();
        self.stack_done.clear();

        for ri in 0..self.roots.len() {
            let r = self.roots[ri];
            if self.seen[r as usize] != 0 {
                continue;
            }
            self.seen[r as usize] = 1;
            self.stack_node.push(r);
            self.stack_done.push(0);
            while let (Some(b), Some(done)) = (self.stack_node.pop(), self.stack_done.pop()) {
                if done != 0 {
                    self.post.push(b);
                    continue;
                }
                self.stack_node.push(b);
                self.stack_done.push(1);
                let s0 = self.succ_off[b as usize] as usize;
                let s1 = self.succ_off[b as usize + 1] as usize;
                for j in s0..s1 {
                    let s = self.succs[j];
                    if self.seen[s as usize] == 0 {
                        self.seen[s as usize] = 1;
                        self.stack_node.push(s);
                        self.stack_done.push(0);
                    }
                }
            }
        }

        dom.blk_to_num.resize(n, -1);
        for (i, &b) in self.post.iter().enumerate() {
            dom.blk_to_num[b as usize] = i as i32;
        }
        self.order.clear();
        for &b in self.post.iter().rev() {
            if b != 0 && self.pred_cnt[b as usize] > 0 {
                self.order.push(b);
            }
        }

        self.num_idom.clear();
        self.num_idom.resize(n + 1, -1);
        self.num_idom[top as usize] = top as i32;
        for &r in &self.roots {
            let rn = dom.blk_to_num[r as usize];
            if rn >= 0 {
                self.num_idom[rn as usize] = top as i32;
            }
        }

        let mut chg = true;
        while chg {
            chg = false;
            for oi in 0..self.order.len() {
                let b = self.order[oi];
                let nb = dom.blk_to_num[b as usize] as usize;
                let p0 = self.pred_off[b as usize] as usize;
                let p1 = self.pred_off[b as usize + 1] as usize;
                let mut nw: i32 = -1;
                for j in p0..p1 {
                    let np = dom.blk_to_num[self.preds[j] as usize];
                    if np < 0 || self.num_idom[np as usize] < 0 {
                        continue;
                    }
                    if nw < 0 {
                        nw = np;
                    } else {
                        let mut a = nw as u32;
                        let mut c = np as u32;
                        while a != c {
                            while a < c {
                                a = self.num_idom[a as usize] as u32;
                            }
                            while c < a {
                                c = self.num_idom[c as usize] as u32;
                            }
                        }
                        nw = a as i32;
                    }
                }
                if nw >= 0 && self.num_idom[nb] != nw {
                    self.num_idom[nb] = nw;
                    chg = true;
                }
            }
        }

        // Build dominator tree children.
        self.kid_cnt.clear();
        self.kid_cnt.resize(n + 1, 0);
        for i in 0..n {
            if self.num_idom[i] >= 0 {
                self.kid_cnt[self.num_idom[i] as usize] += 1;
            }
        }
        self.kid_off.clear();
        self.kid_off.resize(n + 2, 0);
        for i in 0..=n {
            self.kid_off[i + 1] = self.kid_off[i] + self.kid_cnt[i];
        }
        self.kids.clear();
        self.kids.resize(n + 1, 0);
        self.cur.clear();
        self.cur.extend_from_slice(&self.kid_off[..n]);
        let mut cur_top = self.kid_off[top as usize] as usize;
        for i in 0..n {
            let p = self.num_idom[i];
            if p >= 0 {
                let pu = p as usize;
                if pu == top as usize {
                    self.kids[cur_top] = i as u32;
                    cur_top += 1;
                } else {
                    let slot = &mut self.cur[pu];
                    self.kids[*slot as usize] = i as u32;
                    *slot += 1;
                }
            }
        }

        // Iterative DFS entry/exit times.
        dom.pre.resize(n + 1, 0);
        dom.out.resize(n + 1, 0);
        self.stack_node.clear();
        self.stack_done.clear();
        self.stack_node.push(top);
        self.stack_done.push(0);
        let mut t = 0u32;
        while let (Some(node), Some(done)) = (self.stack_node.pop(), self.stack_done.pop()) {
            if done != 0 {
                dom.out[node as usize] = t;
                t += 1;
                continue;
            }
            dom.pre[node as usize] = t;
            t += 1;
            self.stack_node.push(node);
            self.stack_done.push(1);
            let k0 = self.kid_off[node as usize] as usize;
            let k1 = self.kid_off[node as usize + 1] as usize;
            for j in k0..k1 {
                self.stack_node.push(self.kids[j]);
                self.stack_done.push(0);
            }
        }
    }
}

/// Reusable per-thread scratch arena for flat SPIR-V passes (`prepass`, `integer_only_inputs`,
/// `promote_locals`).
#[derive(Debug, Default)]
pub struct SpvScratch {
    pub(crate) ins: Vec<InsSpan>,
    pub(crate) fns: Vec<FnSpan>,
    pub(crate) work: Vec<u32>,
    pub(crate) mid: Vec<u32>,
    pub(crate) out_words: Vec<u32>,

    // Per-ID dense scratch (sized to `bound` on demand; reset via clear/resize or active lists).
    pub(crate) defs: Vec<u32>,
    pub(crate) ptrs: Vec<u32>,
    pub(crate) chain_of: Vec<u32>,
    pub(crate) load_of: Vec<u32>,
    pub(crate) type_off: Vec<u32>,
    pub(crate) txq_type: Vec<u32>,
    pub(crate) pre_flags: Vec<u16>,
    pub(crate) prom_flags: Vec<u8>,
    pub(crate) store_blk: Vec<u32>,
    pub(crate) store_idx: Vec<u32>,
    pub(crate) store_val: Vec<u32>,
    pub(crate) load_head: Vec<i32>,
    pub(crate) remap_to: Vec<u32>,
    pub(crate) label_to_blk: Vec<i32>,

    // integer_only_inputs dense scratch
    pub(crate) int_flags: Vec<u8>,
    pub(crate) var_sc: Vec<i32>,
    pub(crate) var_ptr: Vec<u32>,
    pub(crate) loc_of: Vec<u32>,
    pub(crate) use_head: Vec<i32>,
    pub(crate) uses: Vec<UseRef>,
    pub(crate) use_next: Vec<i32>,
    pub(crate) seen_gen: Vec<u32>,
    pub(crate) cand_vals: Vec<u32>,

    // Active lists / per-function scratch
    pub(crate) loads: Vec<LoadNode>,
    pub(crate) raw_edges: Vec<CfgEdge>,
    pub(crate) body: Vec<InsSpan>,
    pub(crate) next_body: Vec<InsSpan>,
    pub(crate) fvar_list: Vec<u32>,
    pub(crate) bad_list: Vec<u32>,
    pub(crate) good_list: Vec<u32>,
    pub(crate) remap_keys: Vec<u32>,
    pub(crate) all_good_list: Vec<u32>,
    pub(crate) blk_labels: Vec<u32>,
    pub(crate) rsq_sites: Vec<u32>,
    pub(crate) txq_bad: Vec<u32>,
    pub(crate) dom: DomTree,
    pub(crate) dom_scratch: DomScratch,
}

impl SpvScratch {
    /// Allocate a new empty scratch arena.
    pub fn new() -> Self {
        Self::default()
    }

    /// Shrink oversized per-ID buffers after processing an outlier module (`bound > 256K`)
    /// so worker threads do not hold excessive RAM on 8 GB Android devices.
    pub(crate) fn maybe_trim(&mut self, bound: usize) {
        if bound <= SCRATCH_RETAIN_MAX_IDS {
            return;
        }
        fn trim_vec<T>(v: &mut Vec<T>) {
            if v.capacity() > SCRATCH_RETAIN_MAX_IDS {
                v.clear();
                v.shrink_to(SCRATCH_RETAIN_MAX_IDS);
            }
        }
        trim_vec(&mut self.defs);
        trim_vec(&mut self.ptrs);
        trim_vec(&mut self.chain_of);
        trim_vec(&mut self.load_of);
        trim_vec(&mut self.type_off);
        trim_vec(&mut self.txq_type);
        trim_vec(&mut self.pre_flags);
        trim_vec(&mut self.prom_flags);
        trim_vec(&mut self.store_blk);
        trim_vec(&mut self.store_idx);
        trim_vec(&mut self.store_val);
        trim_vec(&mut self.load_head);
        trim_vec(&mut self.remap_to);
        trim_vec(&mut self.label_to_blk);
        trim_vec(&mut self.int_flags);
        trim_vec(&mut self.var_sc);
        trim_vec(&mut self.var_ptr);
        trim_vec(&mut self.loc_of);
        trim_vec(&mut self.use_head);
        trim_vec(&mut self.seen_gen);
    }
}
