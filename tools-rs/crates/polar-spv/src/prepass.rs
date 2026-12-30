//! Flat-buffer fast paths ported directly from `dm/gfx/tools/dmsh_spv.c`.
//!
//! Provides:
//! - [`prepass_bytes`]: single-pass `strip_unused_caps` + `precise_minmax` + `safe_inversesqrt`
//!   + `txq_extra_components` + conservative `SPV_NEED_*` bitmask + optional `promote_locals`.
//! - [`integer_only_inputs_bytes`]: flat-buffer `integer_only_inputs` without full module parse.
//! - [`promote_locals_flat`]: flat-buffer `promote_locals` over `u32` words up to `SPV_MAX_BOUND`.

use crate::consts::*;
use crate::ir::{spv_str_eq, InsSpan};
use crate::scratch::{CfgEdge, FnSpan, LoadNode, SpvScratch, UseRef};

/// Result of [`prepass_bytes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrepassResult {
    /// Rewritten SPIR-V binary bytes.
    pub bytes: Vec<u8>,
    /// Sorted canonical names of capabilities dropped by `strip_unused_caps`.
    pub dropped_caps: Vec<String>,
    /// Count of `FMin`/`FMax`/`FClamp` instructions rewritten to `NMin`/`NMax`/`NClamp`.
    pub n_precise: u32,
    /// Conservative `SPV_NEED_*` bitmask (including `SPV_NEED_PROMOTED_IN_C` when promoted here).
    pub needs: u32,
}

/// Result of [`prepass_words`] returning rewritten SPIR-V words directly without a
/// `to_le_bytes` / `from_le_bytes` round-trip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrepassWordsResult {
    /// Rewritten SPIR-V words including the 5-word header.
    pub words: Vec<u32>,
    /// Sorted canonical names of capabilities dropped by `strip_unused_caps`.
    pub dropped_caps: Vec<String>,
    /// Count of `FMin`/`FMax`/`FClamp` instructions rewritten to `NMin`/`NMax`/`NClamp`.
    pub n_precise: u32,
    /// Conservative `SPV_NEED_*` bitmask (including `SPV_NEED_PROMOTED_IN_C` when promoted here).
    pub needs: u32,
}

/// Outcome of [`promote_locals_flat`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromoteFlatOutcome {
    /// Module has no promotable locals (unchanged).
    Unchanged,
    /// Module was rewritten into `words` and these local variable IDs were removed.
    Rewritten { words: Vec<u32>, removed: Vec<u32> },
    /// Module exceeded `SPV_MAX_BOUND` or was malformed — caller should use sparse fallback.
    Fallback,
}

// Bit flags packed into `SpvScratch::pre_flags[id]`
const PF_DECO: u16 = 1 << 0;
const PF_GLSL: u16 = 1 << 1;
const PF_SUP_NAME: u16 = 1 << 2;
const PF_IMG_BUF_S1: u16 = 1 << 3;
const PF_DESC_TYPE: u16 = 1 << 4;
const PF_ARR_DESC: u16 = 1 << 5;
const PF_PTR_FUNC: u16 = 1 << 6;
const PF_PTR_UC_ARR: u16 = 1 << 7;

// Bit flags packed into `SpvScratch::prom_flags[id]`
const PR_DECO: u8 = 1 << 0;
const PR_FVAR: u8 = 1 << 1;
const PR_BAD: u8 = 1 << 2;
const PR_GOOD: u8 = 1 << 3;
const PR_ALL_GOOD: u8 = 1 << 4;
const PR_HAS_STORE: u8 = 1 << 5;
const PR_HAS_REMAP: u8 = 1 << 6;

// Bit flags packed into `SpvScratch::int_flags[id]`
const IF_INT: u8 = 1 << 0;
const IF_INT_OR_IVEC: u8 = 1 << 1;
const IF_HAS_LOC: u8 = 1 << 2;

#[inline]
fn remap_operands_flat(x: &mut [u32], prom_flags: &[u8], remap_to: &[u32], bound: u32) {
    let op = x[0] & 0xffff;
    let len = x.len();
    if op == OP_EXT_INST {
        for w in x.iter_mut().skip(5) {
            let v = *w;
            if v < bound && (prom_flags[v as usize] & PR_HAS_REMAP) != 0 {
                *w = remap_to[v as usize];
            }
        }
    } else if op == OP_COMPOSITE_EXTRACT {
        if len > 3 {
            let v = x[3];
            if v < bound && (prom_flags[v as usize] & PR_HAS_REMAP) != 0 {
                x[3] = remap_to[v as usize];
            }
        }
    } else if op == OP_COMPOSITE_INSERT || op == OP_VECTOR_SHUFFLE {
        if len > 3 {
            let v = x[3];
            if v < bound && (prom_flags[v as usize] & PR_HAS_REMAP) != 0 {
                x[3] = remap_to[v as usize];
            }
        }
        if len > 4 {
            let v = x[4];
            if v < bound && (prom_flags[v as usize] & PR_HAS_REMAP) != 0 {
                x[4] = remap_to[v as usize];
            }
        }
    } else if op == OP_LOOP_MERGE || op == OP_SELECTION_MERGE {
        // nothing
    } else if op == OP_SWITCH {
        if len > 1 {
            let v = x[1];
            if v < bound && (prom_flags[v as usize] & PR_HAS_REMAP) != 0 {
                x[1] = remap_to[v as usize];
            }
        }
    } else if is_no_result_op(op) {
        let mask_at = crate::passes::image_operands_mask_at(op);
        for (i, w) in x.iter_mut().enumerate().skip(1) {
            if mask_at == Some(i) {
                continue;
            }
            let v = *w;
            if v < bound && (prom_flags[v as usize] & PR_HAS_REMAP) != 0 {
                *w = remap_to[v as usize];
            }
        }
    } else {
        let mask_at = crate::passes::image_operands_mask_at(op);
        for (i, w) in x.iter_mut().enumerate().skip(3) {
            if mask_at == Some(i) {
                continue;
            }
            let v = *w;
            if v < bound && (prom_flags[v as usize] & PR_HAS_REMAP) != 0 {
                *w = remap_to[v as usize];
            }
        }
    }
}

/// Flat-buffer `promote_locals` operating directly on SPIR-V words (including 5-word header).
///
/// Byte-identical to `dmsh_spv.c::spv_promote_locals` and `vk_android_spv.py::_promote`.
pub fn promote_locals_flat(in_words: &[u32], scratch: &mut SpvScratch) -> PromoteFlatOutcome {
    let in_nwords = in_words.len();
    if in_nwords < 5 || in_words[0] != MAGIC {
        return PromoteFlatOutcome::Fallback;
    }
    let bound = in_words[3];
    if bound == 0 || bound > SPV_MAX_BOUND {
        return PromoteFlatOutcome::Fallback;
    }
    let bsz = bound as usize;

    scratch.work.clear();
    scratch.work.extend_from_slice(in_words);
    scratch.ins.clear();

    let mut pos = 5usize;
    let mut first_fn: Option<usize> = None;
    while pos < in_nwords {
        let len = (scratch.work[pos] >> 16) as usize;
        if len == 0 || pos + len > in_nwords {
            return PromoteFlatOutcome::Fallback;
        }
        if first_fn.is_none() && (scratch.work[pos] & 0xffff) == OP_FUNCTION {
            first_fn = Some(scratch.ins.len());
        }
        scratch.ins.push(InsSpan {
            off: pos as u32,
            len: len as u32,
        });
        pos += len;
    }

    let Some(first_fn) = first_fn else {
        return PromoteFlatOutcome::Unchanged;
    };

    scratch.prom_flags.clear();
    scratch.prom_flags.resize(bsz, 0);
    for k in 0..first_fn {
        let span = scratch.ins[k];
        let x = &scratch.work[span.off as usize..(span.off + span.len) as usize];
        if (x[0] & 0xffff) == OP_DECORATE && span.len >= 2 && x[1] < bound {
            scratch.prom_flags[x[1] as usize] |= PR_DECO;
        }
    }

    scratch.fns.clear();
    let mut any_fvar = false;
    let n_ins = scratch.ins.len();
    let mut i = first_fn;
    while i < n_ins {
        if (scratch.work[scratch.ins[i].off as usize] & 0xffff) == OP_FUNCTION {
            let a = i as u32;
            i += 1;
            while i < n_ins {
                let span = scratch.ins[i];
                let x = &scratch.work[span.off as usize..(span.off + span.len) as usize];
                let op = x[0] & 0xffff;
                if op == OP_VARIABLE
                    && span.len == 4
                    && x[3] == SC_FUNCTION
                    && x[2] < bound
                    && (scratch.prom_flags[x[2] as usize] & PR_DECO) == 0
                {
                    any_fvar = true;
                }
                if op == OP_FUNCTION_END {
                    break;
                }
                i += 1;
            }
            if i >= n_ins {
                scratch.maybe_trim(bsz);
                return PromoteFlatOutcome::Fallback;
            }
            scratch.fns.push(FnSpan {
                start: a,
                end: i as u32,
            });
        }
        i += 1;
    }

    if scratch.fns.is_empty() || !any_fvar {
        scratch.maybe_trim(bsz);
        return PromoteFlatOutcome::Unchanged;
    }

    // Resize per-ID arrays once for all functions.
    scratch.store_blk.resize(bsz, 0);
    scratch.store_idx.resize(bsz, 0);
    scratch.store_val.resize(bsz, 0);
    scratch.load_head.clear();
    scratch.load_head.resize(bsz, -1);
    scratch.remap_to.resize(bsz, 0);
    scratch.label_to_blk.clear();
    scratch.label_to_blk.resize(bsz, -1);
    scratch.all_good_list.clear();

    let n_fns = scratch.fns.len();
    let mut fn_saved: Vec<Option<Vec<InsSpan>>> = vec![None; n_fns];
    let mut any_changed = false;

    for fi in 0..n_fns {
        let fspan = scratch.fns[fi];
        let a = fspan.start as usize;
        let e = fspan.end as usize;
        scratch.body.clear();
        scratch.body.extend_from_slice(&scratch.ins[a..=e]);

        scratch.fvar_list.clear();
        for &span in &scratch.body {
            let x = &scratch.work[span.off as usize..(span.off + span.len) as usize];
            if (x[0] & 0xffff) == OP_VARIABLE
                && span.len == 4
                && x[3] == SC_FUNCTION
                && x[2] < bound
                && (scratch.prom_flags[x[2] as usize] & PR_DECO) == 0
            {
                let v = x[2] as usize;
                if (scratch.prom_flags[v] & PR_FVAR) == 0 {
                    scratch.prom_flags[v] |= PR_FVAR;
                    scratch.fvar_list.push(x[2]);
                }
            }
        }
        if scratch.fvar_list.is_empty() {
            continue;
        }

        let mut dom_ok = false;
        scratch.blk_labels.clear();
        scratch.raw_edges.clear();
        let mut changed_fn = false;
        let mut failed = false;

        while !scratch.fvar_list.is_empty() {
            let need_cfg = !dom_ok;
            let mut cur_blk = 0u32;
            let mut has_blk = false;
            scratch.bad_list.clear();
            scratch.good_list.clear();
            scratch.remap_keys.clear();
            scratch.loads.clear();
            if need_cfg {
                scratch.blk_labels.clear();
                scratch.raw_edges.clear();
            }

            let blen = scratch.body.len();
            for idx in 0..blen {
                let span = scratch.body[idx];
                let x = &scratch.work[span.off as usize..(span.off + span.len) as usize];
                let ilen = span.len as usize;
                let op = x[0] & 0xffff;
                if op == OP_LABEL && ilen >= 2 {
                    if need_cfg {
                        let lbl = x[1];
                        if lbl >= bound {
                            failed = true;
                            break;
                        }
                        cur_blk = scratch.blk_labels.len() as u32;
                        scratch.label_to_blk[lbl as usize] = cur_blk as i32;
                        scratch.blk_labels.push(lbl);
                    } else {
                        let b = scratch.label_to_blk[x[1] as usize];
                        cur_blk = if b >= 0 { b as u32 } else { 0 };
                    }
                    has_blk = true;
                    continue;
                }
                if op == OP_BRANCH {
                    if need_cfg && has_blk && ilen >= 2 {
                        scratch.raw_edges.push(CfgEdge {
                            from: cur_blk,
                            to: x[1],
                        });
                    }
                    continue;
                }
                if op == OP_BRANCH_CONDITIONAL {
                    if need_cfg && has_blk && ilen >= 4 {
                        scratch.raw_edges.push(CfgEdge {
                            from: cur_blk,
                            to: x[2],
                        });
                        scratch.raw_edges.push(CfgEdge {
                            from: cur_blk,
                            to: x[3],
                        });
                    }
                    continue;
                }
                if op == OP_SWITCH {
                    if need_cfg && has_blk && ilen >= 3 {
                        scratch.raw_edges.push(CfgEdge {
                            from: cur_blk,
                            to: x[2],
                        });
                        let mut j = 4usize;
                        while j < ilen {
                            scratch.raw_edges.push(CfgEdge {
                                from: cur_blk,
                                to: x[j],
                            });
                            j += 2;
                        }
                    }
                    continue;
                }
                if op == OP_RETURN || op == OP_FUNCTION_END {
                    continue;
                }
                if op == OP_VARIABLE
                    && ilen >= 3
                    && x[2] < bound
                    && (scratch.prom_flags[x[2] as usize] & PR_FVAR) != 0
                {
                    continue;
                }
                if op == OP_STORE
                    && ilen == 3
                    && x[1] < bound
                    && (scratch.prom_flags[x[1] as usize] & PR_FVAR) != 0
                    && !(x[2] < bound && (scratch.prom_flags[x[2] as usize] & PR_FVAR) != 0)
                {
                    let v = x[1] as usize;
                    if (scratch.prom_flags[v] & PR_HAS_STORE) != 0 {
                        if (scratch.prom_flags[v] & PR_BAD) == 0 {
                            scratch.prom_flags[v] |= PR_BAD;
                            scratch.bad_list.push(x[1]);
                        }
                    } else {
                        scratch.prom_flags[v] |= PR_HAS_STORE;
                        scratch.store_blk[v] = cur_blk;
                        scratch.store_idx[v] = idx as u32;
                        scratch.store_val[v] = x[2];
                    }
                    continue;
                }
                if op == OP_LOAD
                    && ilen == 4
                    && x[3] < bound
                    && (scratch.prom_flags[x[3] as usize] & PR_FVAR) != 0
                {
                    let v = x[3] as usize;
                    let node_idx = scratch.loads.len() as i32;
                    scratch.loads.push(LoadNode {
                        blk: cur_blk,
                        idx: idx as u32,
                        res: x[2],
                        next: scratch.load_head[v],
                    });
                    scratch.load_head[v] = node_idx;
                    continue;
                }
                for &w in x.iter().skip(1) {
                    if w < bound
                        && (scratch.prom_flags[w as usize] & PR_FVAR) != 0
                        && (scratch.prom_flags[w as usize] & PR_BAD) == 0
                    {
                        scratch.prom_flags[w as usize] |= PR_BAD;
                        scratch.bad_list.push(w);
                    }
                }
            }

            if failed {
                break;
            }

            if need_cfg {
                if scratch.blk_labels.is_empty() {
                    // Reset store/load flags before exiting loop.
                    for &v in &scratch.fvar_list {
                        scratch.prom_flags[v as usize] &= !PR_HAS_STORE;
                        scratch.load_head[v as usize] = -1;
                    }
                    break;
                }
                let mut valid = 0usize;
                for ei in 0..scratch.raw_edges.len() {
                    let e = scratch.raw_edges[ei];
                    if e.to < bound {
                        let tb = scratch.label_to_blk[e.to as usize];
                        if tb >= 0 {
                            scratch.raw_edges[valid] = CfgEdge {
                                from: e.from,
                                to: tb as u32,
                            };
                            valid += 1;
                        }
                    }
                }
                scratch.raw_edges.truncate(valid);
                scratch.dom_scratch.build(
                    &mut scratch.dom,
                    scratch.blk_labels.len() as u32,
                    &scratch.raw_edges,
                );
                dom_ok = true;
            }

            // Decide good variables.
            for vi in 0..scratch.fvar_list.len() {
                let v = scratch.fvar_list[vi];
                let vu = v as usize;
                if (scratch.prom_flags[vu] & PR_BAD) != 0 {
                    continue;
                }
                let lh = scratch.load_head[vu];
                if (scratch.prom_flags[vu] & PR_HAS_STORE) == 0 {
                    if lh < 0 {
                        scratch.prom_flags[vu] |= PR_GOOD;
                        scratch.good_list.push(v);
                    }
                    continue;
                }
                let sblk = scratch.store_blk[vu];
                let sidx = scratch.store_idx[vu];
                let val = scratch.store_val[vu];
                let mut ok = true;
                let mut li = lh;
                while li >= 0 {
                    let ln = scratch.loads[li as usize];
                    if !((ln.blk == sblk && ln.idx > sidx)
                        || (ln.blk != sblk && scratch.dom.dominates(sblk, ln.blk)))
                    {
                        ok = false;
                        break;
                    }
                    li = ln.next;
                }
                if ok {
                    scratch.prom_flags[vu] |= PR_GOOD;
                    scratch.good_list.push(v);
                    let mut li = lh;
                    while li >= 0 {
                        let ln = scratch.loads[li as usize];
                        if ln.res >= bound {
                            failed = true;
                            break;
                        }
                        let ru = ln.res as usize;
                        if (scratch.prom_flags[ru] & PR_HAS_REMAP) == 0 {
                            scratch.prom_flags[ru] |= PR_HAS_REMAP;
                            scratch.remap_keys.push(ln.res);
                        }
                        scratch.remap_to[ru] = val;
                        li = ln.next;
                    }
                    if failed {
                        break;
                    }
                }
            }

            // Reset per-pass store/load markers in O(fvar_list.len()).
            for &v in &scratch.fvar_list {
                scratch.prom_flags[v as usize] &= !PR_HAS_STORE;
                scratch.load_head[v as usize] = -1;
            }

            if failed || scratch.good_list.is_empty() {
                break;
            }

            // Resolve chained remaps (guard against degenerate cycles).
            if !scratch.remap_keys.is_empty() {
                for ki in 0..scratch.remap_keys.len() {
                    let k = scratch.remap_keys[ki];
                    let mut v = scratch.remap_to[k as usize];
                    let mut steps = 0u32;
                    while v < bound && (scratch.prom_flags[v as usize] & PR_HAS_REMAP) != 0 {
                        v = scratch.remap_to[v as usize];
                        steps += 1;
                        if steps > bound {
                            failed = true;
                            break;
                        }
                    }
                    if failed {
                        break;
                    }
                    scratch.remap_to[k as usize] = v;
                }
            }
            if failed {
                break;
            }

            // Filter and remap body instructions.
            let do_remap = !scratch.remap_keys.is_empty();
            scratch.next_body.clear();
            for &span in &scratch.body {
                let off = span.off as usize;
                let ilen = span.len as usize;
                let x = &mut scratch.work[off..off + ilen];
                let op = x[0] & 0xffff;
                if op == OP_VARIABLE
                    && ilen >= 3
                    && x[2] < bound
                    && (scratch.prom_flags[x[2] as usize] & PR_GOOD) != 0
                {
                    continue;
                }
                if op == OP_STORE
                    && ilen == 3
                    && x[1] < bound
                    && (scratch.prom_flags[x[1] as usize] & PR_GOOD) != 0
                {
                    continue;
                }
                if op == OP_LOAD
                    && ilen == 4
                    && x[3] < bound
                    && (scratch.prom_flags[x[3] as usize] & PR_GOOD) != 0
                {
                    continue;
                }
                if do_remap {
                    remap_operands_flat(x, &scratch.prom_flags, &scratch.remap_to, bound);
                }
                scratch.next_body.push(span);
            }
            std::mem::swap(&mut scratch.body, &mut scratch.next_body);
            changed_fn = true;

            for &v in &scratch.good_list {
                let vu = v as usize;
                scratch.prom_flags[vu] &= !(PR_GOOD | PR_FVAR);
                if (scratch.prom_flags[vu] & PR_ALL_GOOD) == 0 {
                    scratch.prom_flags[vu] |= PR_ALL_GOOD;
                    scratch.all_good_list.push(v);
                }
            }
            for &v in &scratch.bad_list {
                let vu = v as usize;
                scratch.prom_flags[vu] &= !(PR_BAD | PR_FVAR);
            }
            for &k in &scratch.remap_keys {
                scratch.prom_flags[k as usize] &= !PR_HAS_REMAP;
            }
            scratch
                .fvar_list
                .retain(|&v| (scratch.prom_flags[v as usize] & PR_FVAR) != 0);
        }

        // Clean up per-function flags.
        for &v in &scratch.fvar_list {
            let vu = v as usize;
            scratch.prom_flags[vu] &= !(PR_FVAR | PR_BAD | PR_GOOD | PR_HAS_STORE);
            scratch.load_head[vu] = -1;
        }
        for &v in &scratch.good_list {
            scratch.prom_flags[v as usize] &= !PR_GOOD;
        }
        for &v in &scratch.bad_list {
            scratch.prom_flags[v as usize] &= !PR_BAD;
        }
        for &k in &scratch.remap_keys {
            scratch.prom_flags[k as usize] &= !PR_HAS_REMAP;
        }
        for &lbl in &scratch.blk_labels {
            scratch.label_to_blk[lbl as usize] = -1;
        }

        if failed {
            scratch.maybe_trim(bsz);
            return PromoteFlatOutcome::Fallback;
        }
        if changed_fn {
            fn_saved[fi] = Some(scratch.body.clone());
            any_changed = true;
        }
    }

    if !any_changed {
        scratch.maybe_trim(bsz);
        return PromoteFlatOutcome::Unchanged;
    }

    // Rebuild flat SPIR-V words.
    scratch.out_words.clear();
    scratch.out_words.reserve(in_nwords);
    scratch.out_words.extend_from_slice(&scratch.work[..5]);

    for k in 0..first_fn {
        let span = scratch.ins[k];
        let x = &scratch.work[span.off as usize..(span.off + span.len) as usize];
        let op = x[0] & 0xffff;
        if (op == OP_NAME || op == OP_DECORATE)
            && span.len >= 2
            && x[1] < bound
            && (scratch.prom_flags[x[1] as usize] & PR_ALL_GOOD) != 0
        {
            continue;
        }
        scratch.out_words.extend_from_slice(x);
    }

    let mut ip = first_fn;
    for (fi, saved) in fn_saved.into_iter().enumerate() {
        let fspan = scratch.fns[fi];
        let a = fspan.start as usize;
        let e = fspan.end as usize;
        while ip < a {
            let span = scratch.ins[ip];
            scratch.out_words.extend_from_slice(
                &scratch.work[span.off as usize..(span.off + span.len) as usize],
            );
            ip += 1;
        }
        if let Some(sb) = saved {
            for span in sb {
                scratch.out_words.extend_from_slice(
                    &scratch.work[span.off as usize..(span.off + span.len) as usize],
                );
            }
        } else {
            for j in a..=e {
                let span = scratch.ins[j];
                scratch.out_words.extend_from_slice(
                    &scratch.work[span.off as usize..(span.off + span.len) as usize],
                );
            }
        }
        ip = e + 1;
    }
    while ip < n_ins {
        let span = scratch.ins[ip];
        scratch
            .out_words
            .extend_from_slice(&scratch.work[span.off as usize..(span.off + span.len) as usize]);
        ip += 1;
    }

    let words = scratch.out_words.clone();
    let removed = scratch.all_good_list.clone();
    scratch.maybe_trim(bsz);
    PromoteFlatOutcome::Rewritten { words, removed }
}

/// Fast-path `integer_only_inputs` directly on raw SPIR-V bytes (matches `dmsh_spv.c::spv_integer_only_inputs`).
///
/// Returns `Some(sorted_locs)` on success, or `None` if malformed, `bound > SPV_MAX_FAST_BOUND`,
/// or recursion depth > 256 (caller falls back to [`crate::reflect::integer_only_inputs`]).
pub fn integer_only_inputs_bytes(data: &[u8], scratch: &mut SpvScratch) -> Option<Vec<u32>> {
    if data.len() < 20 || !data.len().is_multiple_of(4) {
        return None;
    }
    scratch.work.clear();
    scratch.work.reserve(data.len() / 4);
    for &chunk in data.as_chunks::<4>().0 {
        scratch.work.push(u32::from_le_bytes(chunk));
    }
    let in_nwords = scratch.work.len();
    if scratch.work[0] != MAGIC {
        return None;
    }
    let bound = scratch.work[3];
    if bound == 0 || bound > SPV_MAX_FAST_BOUND {
        return None;
    }
    let bsz = bound as usize;

    scratch.ins.clear();
    let mut pos = 5usize;
    let mut first_fn: Option<usize> = None;
    let mut entry_idx: Option<usize> = None;
    let mut total_uses = 0usize;

    while pos < in_nwords {
        let len = (scratch.work[pos] >> 16) as usize;
        if len == 0 || pos + len > in_nwords {
            return None;
        }
        let op = scratch.work[pos] & 0xffff;
        if first_fn.is_none() {
            if op == OP_FUNCTION {
                first_fn = Some(scratch.ins.len());
            } else if op == OP_ENTRY_POINT {
                entry_idx = Some(scratch.ins.len());
            }
        }
        total_uses += match op {
            OP_LOAD | OP_COMPOSITE_EXTRACT | OP_COPY_OBJECT | OP_BITCAST => usize::from(len > 3),
            OP_STORE => {
                if len > 2 {
                    2
                } else {
                    usize::from(len > 1)
                }
            }
            OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN => len.saturating_sub(3),
            OP_ENTRY_POINT | OP_NAME | OP_DECORATE | OP_MEMBER_DECORATE => 0,
            _ => len.saturating_sub(1),
        };
        scratch.ins.push(InsSpan {
            off: pos as u32,
            len: len as u32,
        });
        pos += len;
    }

    let Some(entry_idx) = entry_idx else {
        return Some(Vec::new());
    };
    let n_ins = scratch.ins.len();
    let first_fn = first_fn.unwrap_or(n_ins);

    scratch.type_off.clear();
    scratch.type_off.resize(bsz, 0);
    scratch.int_flags.clear();
    scratch.int_flags.resize(bsz, 0);
    scratch.var_sc.clear();
    scratch.var_sc.resize(bsz, -1);
    scratch.var_ptr.clear();
    scratch.var_ptr.resize(bsz, 0);
    scratch.loc_of.clear();
    scratch.loc_of.resize(bsz, 0);

    for k in 0..first_fn {
        let span = scratch.ins[k];
        let x = &scratch.work[span.off as usize..(span.off + span.len) as usize];
        let len = span.len as usize;
        let op = x[0] & 0xffff;
        if (19..=39).contains(&op) && len >= 2 && x[1] < bound {
            scratch.type_off[x[1] as usize] = span.off;
            if op == OP_TYPE_INT {
                scratch.int_flags[x[1] as usize] |= IF_INT | IF_INT_OR_IVEC;
            }
        } else if op == OP_DECORATE && len >= 4 && x[1] < bound && x[2] == DEC_LOCATION {
            scratch.int_flags[x[1] as usize] |= IF_HAS_LOC;
            scratch.loc_of[x[1] as usize] = x[3];
        } else if op == OP_VARIABLE && len >= 4 && x[2] < bound {
            scratch.var_ptr[x[2] as usize] = x[1];
            scratch.var_sc[x[2] as usize] = x[3] as i32;
        }
    }
    for k in first_fn..n_ins {
        let span = scratch.ins[k];
        let x = &scratch.work[span.off as usize..(span.off + span.len) as usize];
        if (x[0] & 0xffff) == OP_VARIABLE && span.len >= 4 && x[2] < bound {
            scratch.var_ptr[x[2] as usize] = x[1];
            scratch.var_sc[x[2] as usize] = x[3] as i32;
        }
    }
    for k in 0..first_fn {
        let span = scratch.ins[k];
        let x = &scratch.work[span.off as usize..(span.off + span.len) as usize];
        if (x[0] & 0xffff) == OP_TYPE_VECTOR
            && span.len >= 3
            && x[1] < bound
            && x[2] < bound
            && (scratch.int_flags[x[2] as usize] & IF_INT) != 0
        {
            scratch.int_flags[x[1] as usize] |= IF_INT_OR_IVEC;
        }
    }

    let ep_span = scratch.ins[entry_idx];
    let ep_off = ep_span.off as usize;
    let ep_len = ep_span.len as usize;
    let mut ep_i = 3usize;
    while ep_i < ep_len {
        let w = scratch.work[ep_off + ep_i];
        ep_i += 1;
        if (w & 0xff) == 0 || (w & 0xff00) == 0 || (w & 0xff_0000) == 0 || (w & 0xff00_0000) == 0 {
            break;
        }
    }

    // Quick check for non-integer Input vars.
    let mut any_cand = false;
    for i in ep_i..ep_len {
        let vid = scratch.work[ep_off + i];
        if vid < bound
            && scratch.var_sc[vid as usize] == SC_INPUT as i32
            && (scratch.int_flags[vid as usize] & IF_HAS_LOC) != 0
        {
            let ptr = scratch.var_ptr[vid as usize];
            if ptr < bound && scratch.type_off[ptr as usize] != 0 {
                let pto = scratch.type_off[ptr as usize] as usize;
                let pt0 = scratch.work[pto];
                if (pt0 & 0xffff) == OP_TYPE_POINTER
                    && (pt0 >> 16) >= 4
                    && scratch.work[pto + 3] < bound
                    && (scratch.int_flags[scratch.work[pto + 3] as usize] & IF_INT_OR_IVEC) == 0
                {
                    any_cand = true;
                    break;
                }
            }
        }
    }
    if !any_cand {
        scratch.maybe_trim(bsz);
        return Some(Vec::new());
    }

    scratch.use_head.clear();
    scratch.use_head.resize(bsz, -1);
    scratch.uses.clear();
    scratch.uses.reserve(total_uses);
    scratch.use_next.clear();
    scratch.use_next.reserve(total_uses);
    scratch.seen_gen.clear();
    scratch.seen_gen.resize(bsz, 0);

    for k in (0..n_ins).rev() {
        let span = scratch.ins[k];
        let x = &scratch.work[span.off as usize..(span.off + span.len) as usize];
        let len = span.len as usize;
        let op = x[0] & 0xffff;
        if matches!(
            op,
            OP_ENTRY_POINT | OP_NAME | OP_DECORATE | OP_MEMBER_DECORATE
        ) {
            continue;
        }
        let mut push_use = |id: u32, op_pos: u16| {
            if id < bound {
                let ucount = scratch.uses.len() as i32;
                scratch.uses.push(UseRef {
                    ins_idx: k as u32,
                    op_pos,
                });
                scratch.use_next.push(scratch.use_head[id as usize]);
                scratch.use_head[id as usize] = ucount;
            }
        };
        if matches!(
            op,
            OP_LOAD | OP_COMPOSITE_EXTRACT | OP_COPY_OBJECT | OP_BITCAST
        ) {
            if len > 3 {
                push_use(x[3], 3);
            }
        } else if op == OP_STORE {
            if len > 2 {
                push_use(x[2], 2);
            }
            if len > 1 {
                push_use(x[1], 1);
            }
        } else if op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN {
            for p in (3..len).rev() {
                push_use(x[p], p as u16);
            }
        } else {
            for p in (1..len).rev() {
                push_use(x[p], p as u16);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn int_bits_rec(
        val: u32,
        bound: u32,
        gen: u32,
        seen_gen: &mut [u32],
        depth: u32,
        words: &[u32],
        ins: &[InsSpan],
        use_head: &[i32],
        uses: &[UseRef],
        use_next: &[i32],
        int_flags: &[u8],
        var_sc: &[i32],
    ) -> i32 {
        if val >= bound {
            return 0;
        }
        if seen_gen[val as usize] == gen {
            return 1;
        }
        if depth > 256 {
            return -1;
        }
        seen_gen[val as usize] = gen;
        let mut ui = use_head[val as usize];
        if ui < 0 {
            return 0;
        }
        while ui >= 0 {
            let u = uses[ui as usize];
            let span = ins[u.ins_idx as usize];
            let x = &words[span.off as usize..(span.off + span.len) as usize];
            let op = x[0] & 0xffff;
            if op == OP_BITCAST
                && span.len >= 2
                && x[1] < bound
                && (int_flags[x[1] as usize] & IF_INT_OR_IVEC) != 0
            {
                ui = use_next[ui as usize];
                continue;
            }
            if (op == OP_COPY_OBJECT || op == OP_COMPOSITE_EXTRACT)
                && u.op_pos == 3
                && span.len >= 3
            {
                let r = int_bits_rec(
                    x[2],
                    bound,
                    gen,
                    seen_gen,
                    depth + 1,
                    words,
                    ins,
                    use_head,
                    uses,
                    use_next,
                    int_flags,
                    var_sc,
                );
                if r <= 0 {
                    return r;
                }
                ui = use_next[ui as usize];
                continue;
            }
            if op == OP_STORE && u.op_pos == 2 && span.len >= 2 {
                let var = x[1];
                if var >= bound || var_sc[var as usize] != SC_FUNCTION as i32 {
                    return 0;
                }
                let mut vi = use_head[var as usize];
                while vi >= 0 {
                    let vk = uses[vi as usize].ins_idx as usize;
                    let yop = words[ins[vk].off as usize] & 0xffff;
                    if yop != OP_LOAD && yop != OP_STORE {
                        return 0;
                    }
                    vi = use_next[vi as usize];
                }
                let mut vi = use_head[var as usize];
                while vi >= 0 {
                    let vu = uses[vi as usize];
                    let vspan = ins[vu.ins_idx as usize];
                    let y = &words[vspan.off as usize..(vspan.off + vspan.len) as usize];
                    if (y[0] & 0xffff) == OP_LOAD && vu.op_pos == 3 && vspan.len >= 3 {
                        let r = int_bits_rec(
                            y[2],
                            bound,
                            gen,
                            seen_gen,
                            depth + 1,
                            words,
                            ins,
                            use_head,
                            uses,
                            use_next,
                            int_flags,
                            var_sc,
                        );
                        if r <= 0 {
                            return r;
                        }
                    }
                    vi = use_next[vi as usize];
                }
                ui = use_next[ui as usize];
                continue;
            }
            return 0;
        }
        1
    }

    let mut out_locs = Vec::new();
    let mut gen = 0u32;
    for i in ep_i..ep_len {
        let vid = scratch.work[ep_off + i];
        if vid >= bound
            || scratch.var_sc[vid as usize] != SC_INPUT as i32
            || (scratch.int_flags[vid as usize] & IF_HAS_LOC) == 0
        {
            continue;
        }
        let ptr = scratch.var_ptr[vid as usize];
        if ptr >= bound || scratch.type_off[ptr as usize] == 0 {
            continue;
        }
        let pto = scratch.type_off[ptr as usize] as usize;
        let pt0 = scratch.work[pto];
        if (pt0 & 0xffff) != OP_TYPE_POINTER || (pt0 >> 16) < 4 {
            continue;
        }
        let pty = scratch.work[pto + 3];
        if pty >= bound || (scratch.int_flags[pty as usize] & IF_INT_OR_IVEC) != 0 {
            continue;
        }

        scratch.cand_vals.clear();
        let mut ok = true;
        let mut ui = scratch.use_head[vid as usize];
        while ui >= 0 {
            let u = scratch.uses[ui as usize];
            let span = scratch.ins[u.ins_idx as usize];
            let x = &scratch.work[span.off as usize..(span.off + span.len) as usize];
            let op = x[0] & 0xffff;
            if op == OP_LOAD && u.op_pos == 3 && span.len >= 3 {
                scratch.cand_vals.push(x[2]);
            } else if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN)
                && u.op_pos == 3
                && span.len >= 3
            {
                let ac = x[2];
                if ac >= bound {
                    ok = false;
                } else {
                    let mut ai = scratch.use_head[ac as usize];
                    while ai >= 0 {
                        let au = scratch.uses[ai as usize];
                        let aspan = scratch.ins[au.ins_idx as usize];
                        let y = &scratch.work[aspan.off as usize..(aspan.off + aspan.len) as usize];
                        if (y[0] & 0xffff) == OP_LOAD && au.op_pos == 3 && aspan.len >= 3 {
                            scratch.cand_vals.push(y[2]);
                        } else {
                            ok = false;
                        }
                        ai = scratch.use_next[ai as usize];
                    }
                }
            } else {
                ok = false;
            }
            ui = scratch.use_next[ui as usize];
        }

        if ok && !scratch.cand_vals.is_empty() {
            let mut all_ok = true;
            for vi in 0..scratch.cand_vals.len() {
                gen = gen.wrapping_add(1);
                if gen == 0 {
                    scratch.seen_gen.fill(0);
                    gen = 1;
                }
                let r = int_bits_rec(
                    scratch.cand_vals[vi],
                    bound,
                    gen,
                    &mut scratch.seen_gen,
                    0,
                    &scratch.work,
                    &scratch.ins,
                    &scratch.use_head,
                    &scratch.uses,
                    &scratch.use_next,
                    &scratch.int_flags,
                    &scratch.var_sc,
                );
                if r < 0 {
                    scratch.maybe_trim(bsz);
                    return None;
                }
                if r == 0 {
                    all_ok = false;
                    break;
                }
            }
            if all_ok {
                out_locs.push(scratch.loc_of[vid as usize]);
            }
        }
    }

    out_locs.sort_unstable();
    scratch.maybe_trim(bsz);
    Some(out_locs)
}

/// Combined single-pass fast prepass directly on raw SPIR-V bytes (matches `dmsh_spv.c::spv_prepass`).
///
/// Runs:
/// 1. `strip_unused_caps`
/// 2. `precise_minmax`
/// 3. `safe_inversesqrt`
/// 4. `txq_extra_components`
/// 5. Conservative `SPV_NEED_*` bitmask scan
/// 6. Optional `promote_locals_flat` when `do_promote` is true and no prerequisite pass is needed.
///
/// Returns `None` if malformed or `bound > SPV_MAX_FAST_BOUND` (caller falls back to `SpvModule`).
pub fn prepass_bytes(
    data: &[u8],
    do_promote: bool,
    scratch: &mut SpvScratch,
) -> Option<PrepassResult> {
    let p = prepass_words(data, do_promote, scratch)?;
    let mut bytes = Vec::with_capacity(p.words.len() * 4);
    for w in &p.words {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    scratch.mid = p.words;
    let bsz = scratch.mid.get(3).copied().unwrap_or(0) as usize;
    scratch.maybe_trim(bsz);
    Some(PrepassResult {
        bytes,
        dropped_caps: p.dropped_caps,
        n_precise: p.n_precise,
        needs: p.needs,
    })
}

/// Flat-buffer prepass returning rewritten SPIR-V words directly (no `to_le_bytes` round-trip).
///
/// Runs:
/// 1. `strip_unused_caps`
/// 2. `precise_minmax`
/// 3. `safe_inversesqrt`
/// 4. `txq_extra_components`
/// 5. Conservative `SPV_NEED_*` bitmask scan
/// 6. Optional `promote_locals_flat` when `do_promote` is true and no prerequisite pass is needed.
///
/// Returns `None` if malformed or `bound > SPV_MAX_FAST_BOUND` (caller falls back to `SpvModule`).
pub fn prepass_words(
    data: &[u8],
    do_promote: bool,
    scratch: &mut SpvScratch,
) -> Option<PrepassWordsResult> {
    if data.len() < 20 || !data.len().is_multiple_of(4) {
        return None;
    }
    scratch.work.clear();
    scratch.work.reserve(data.len() / 4);
    for &chunk in data.as_chunks::<4>().0 {
        scratch.work.push(u32::from_le_bytes(chunk));
    }
    let in_nwords = scratch.work.len();
    if scratch.work[0] != MAGIC {
        return None;
    }
    let bound = scratch.work[3];
    if bound == 0 || bound > SPV_MAX_FAST_BOUND {
        return None;
    }
    let bsz = bound as usize;

    scratch.ins.clear();
    scratch.type_off.clear();
    scratch.type_off.resize(bsz, 0);
    scratch.txq_type.clear();
    scratch.txq_type.resize(bsz, 0);
    scratch.pre_flags.clear();
    scratch.pre_flags.resize(bsz, 0);
    scratch.rsq_sites.clear();
    scratch.txq_bad.clear();

    let mut pos = 5usize;
    let mut first_fn: Option<usize> = None;
    let mut entry_fn = 0u32;
    let mut glsl_id = 0u32;
    let mut f32_id = 0u32;
    let mut i32_id = 0u32;
    let mut tiny_id = 0u32;
    let mut one_id = 0u32;

    let mut has_f64_cap = false;
    let mut has_il_cap = false;
    let mut has_sg_cap = false;
    let mut has_f64_type = false;
    let mut has_il_op = false;
    let mut has_sg_use = false;
    let mut has_sup_var = false;
    let mut has_sampled_img = false;
    let mut has_op_image = false;
    let mut has_non_entry_fn = false;
    let mut cur_fn_is_non_entry = false;
    let mut needs = 0u32;

    while pos < in_nwords {
        let len = (scratch.work[pos] >> 16) as usize;
        if len == 0 || pos + len > in_nwords {
            scratch.maybe_trim(bsz);
            return None;
        }
        let n_ins_cur = scratch.ins.len();
        let x = &scratch.work[pos..pos + len];
        let op = x[0] & 0xffff;
        scratch.ins.push(InsSpan {
            off: pos as u32,
            len: len as u32,
        });

        if first_fn.is_none() {
            if op == OP_FUNCTION {
                first_fn = Some(n_ins_cur);
                cur_fn_is_non_entry = len >= 3 && x[2] != entry_fn;
                if cur_fn_is_non_entry {
                    has_non_entry_fn = true;
                }
            } else if op == OP_CAPABILITY && len >= 2 {
                if x[1] == CAP_FLOAT64 {
                    has_f64_cap = true;
                } else if is_interlock_cap(x[1]) {
                    has_il_cap = true;
                } else if is_subgroup_cap(x[1]) {
                    has_sg_cap = true;
                }
            } else if op == OP_EXT_INST_IMPORT
                && len >= 3
                && x[1] < bound
                && spv_str_eq(&x[2..], "GLSL.std.450")
            {
                scratch.pre_flags[x[1] as usize] |= PF_GLSL;
                if glsl_id == 0 {
                    glsl_id = x[1];
                }
            } else if op == OP_ENTRY_POINT && len >= 3 {
                entry_fn = x[2];
            } else if op == OP_NAME && len >= 3 && x[1] < bound {
                if spv_str_eq(&x[2..], "support_buffer") {
                    scratch.pre_flags[x[1] as usize] |= PF_SUP_NAME;
                } else if spv_str_eq(&x[2..], HMMA_NAME) {
                    needs |= SPV_NEED_HMMA;
                }
            } else if op == OP_DECORATE && len >= 2 && x[1] < bound {
                scratch.pre_flags[x[1] as usize] |= PF_DECO;
                if len >= 4 && x[2] == DEC_BUILTIN {
                    if is_subgroup_builtin(x[3]) {
                        has_sg_use = true;
                    }
                    if x[3] == BUILTIN_VIEWPORT_INDEX || x[3] == BUILTIN_VIEWPORT_MASK_NV {
                        needs |= SPV_NEED_PRIVATE_VP;
                    }
                }
            } else if op == OP_MEMBER_DECORATE && len >= 5 && x[3] == DEC_BUILTIN {
                if is_subgroup_builtin(x[4]) {
                    has_sg_use = true;
                }
            } else if (19..=39).contains(&op) && len >= 2 && x[1] < bound {
                scratch.type_off[x[1] as usize] = pos as u32;
                if op == OP_TYPE_FLOAT && len >= 3 {
                    if x[2] == 64 {
                        has_f64_type = true;
                    } else if x[2] == 32 && f32_id == 0 {
                        f32_id = x[1];
                    }
                } else if op == OP_TYPE_INT && len >= 4 && x[2] == 32 && x[3] == 1 && i32_id == 0 {
                    i32_id = x[1];
                } else if op == OP_TYPE_IMAGE && len >= 9 {
                    scratch.pre_flags[x[1] as usize] |= PF_DESC_TYPE;
                    if x[3] == DIM_BUFFER && x[7] == 1 {
                        scratch.pre_flags[x[1] as usize] |= PF_IMG_BUF_S1;
                    }
                    if x[7] == 2 && x[8] == 0 {
                        needs |= SPV_NEED_FORMATLESS_CAPS;
                    }
                } else if op == OP_TYPE_SAMPLER {
                    scratch.pre_flags[x[1] as usize] |= PF_DESC_TYPE;
                } else if op == OP_TYPE_SAMPLED_IMAGE && len >= 3 {
                    scratch.pre_flags[x[1] as usize] |= PF_DESC_TYPE;
                    has_sampled_img = true;
                    if x[2] < bound && (scratch.pre_flags[x[2] as usize] & PF_IMG_BUF_S1) != 0 {
                        needs |= SPV_NEED_BUFFER_TEX;
                    }
                } else if (op == OP_TYPE_ARRAY || op == OP_TYPE_RUNTIME_ARRAY) && len >= 3 {
                    if x[2] < bound
                        && (scratch.pre_flags[x[2] as usize] & (PF_DESC_TYPE | PF_ARR_DESC)) != 0
                    {
                        scratch.pre_flags[x[1] as usize] |= PF_ARR_DESC;
                    }
                } else if op == OP_TYPE_POINTER && len >= 4 {
                    if x[2] == SC_FUNCTION {
                        scratch.pre_flags[x[1] as usize] |= PF_PTR_FUNC;
                    } else if x[2] == SC_UNIFORM_CONSTANT
                        && x[3] < bound
                        && (scratch.pre_flags[x[3] as usize] & PF_ARR_DESC) != 0
                    {
                        scratch.pre_flags[x[1] as usize] |= PF_PTR_UC_ARR;
                    }
                }
            } else if op == OP_CONSTANT && len == 4 {
                if f32_id != 0 && x[1] == f32_id && x[3] == 0x0080_0000 && tiny_id == 0 {
                    tiny_id = x[2];
                }
                if i32_id != 0 && x[1] == i32_id && x[3] == 1 && one_id == 0 {
                    one_id = x[2];
                }
            } else if op == OP_VARIABLE && len >= 4 && x[2] < bound {
                if x[3] == SC_UNIFORM && (scratch.pre_flags[x[2] as usize] & PF_SUP_NAME) != 0 {
                    has_sup_var = true;
                } else if x[3] == SC_UNIFORM_CONSTANT
                    && x[1] < bound
                    && (scratch.pre_flags[x[1] as usize] & PF_PTR_UC_ARR) != 0
                {
                    needs |= SPV_NEED_NONUNIFORM;
                }
            }
        } else if op == OP_FUNCTION {
            cur_fn_is_non_entry = len >= 3 && x[2] != entry_fn;
            if cur_fn_is_non_entry {
                has_non_entry_fn = true;
            }
        } else if op == OP_FUNCTION_PARAMETER
            && cur_fn_is_non_entry
            && len >= 2
            && x[1] < bound
            && (scratch.pre_flags[x[1] as usize] & PF_PTR_FUNC) != 0
        {
            needs |= SPV_NEED_SIMPLIFY_HELPER;
        } else if op == OP_VARIABLE
            && len == 4
            && x[3] == SC_FUNCTION
            && x[2] < bound
            && (scratch.pre_flags[x[2] as usize] & PF_DECO) == 0
        {
            needs |= SPV_NEED_PROMOTE;
        } else if op == OP_CONVERT_U_TO_PTR && cur_fn_is_non_entry {
            needs |= SPV_NEED_SIMPLIFY_HELPER | SPV_NEED_LOOP_POOL | SPV_NEED_CACHE_RAW_LOAD;
        } else if ((op == OP_IMAGE_FETCH
            || op == OP_IMAGE_SAMPLE_IMPL
            || op == OP_IMAGE_SAMPLE_EXPL)
            && len >= 6
            && (x[5] & 0x10) != 0)
            || ((op == OP_IMAGE_SAMPLE_DREF_IMPL || op == OP_IMAGE_SAMPLE_DREF_EXPL)
                && len >= 7
                && (x[6] & 0x10) != 0)
        {
            needs |= SPV_NEED_LOWER_IMG_OFF;
        } else if op == OP_IMAGE {
            has_op_image = true;
        } else if (op == OP_IMAGE_QUERY_SIZE_LOD || op == OP_IMAGE_QUERY_SIZE)
            && len >= 4
            && x[2] < bound
        {
            scratch.txq_type[x[2] as usize] = x[1];
            needs |= SPV_NEED_TXQ_EXTRA;
        } else if is_interlock_op(op) {
            has_il_op = true;
        } else if is_subgroup_op(op) {
            has_sg_use = true;
        } else if op == OP_EXT_INST
            && len == 6
            && x[3] < bound
            && (scratch.pre_flags[x[3] as usize] & PF_GLSL) != 0
            && x[4] == GLSL_INVERSE_SQRT
            && f32_id != 0
            && x[1] == f32_id
            && x[3] == glsl_id
        {
            needs |= SPV_NEED_SAFE_RSQ;
            scratch.rsq_sites.push(n_ins_cur as u32);
        }

        pos += len;
    }

    let n_ins = scratch.ins.len();
    let first_fn = first_fn.unwrap_or(n_ins);
    if has_sup_var && has_non_entry_fn {
        needs |= SPV_NEED_SCALE_IDENTITY;
    }
    if has_sampled_img && has_op_image {
        needs |= SPV_NEED_QUERY_IMG_LOAD;
    }

    // Find out-of-bounds TXQ OpCompositeExtract sites.
    if (needs & SPV_NEED_TXQ_EXTRA) != 0 && i32_id != 0 {
        for k in first_fn..n_ins {
            let span = scratch.ins[k];
            let x = &scratch.work[span.off as usize..(span.off + span.len) as usize];
            if (x[0] & 0xffff) == OP_COMPOSITE_EXTRACT
                && span.len == 5
                && x[1] == i32_id
                && x[3] < bound
                && scratch.txq_type[x[3] as usize] != 0
            {
                let t = scratch.txq_type[x[3] as usize];
                let mut ncomp = 1u32;
                if t < bound && scratch.type_off[t as usize] != 0 {
                    let to = scratch.type_off[t as usize] as usize;
                    let t0 = scratch.work[to];
                    if (t0 & 0xffff) == OP_TYPE_VECTOR && (t0 >> 16) >= 4 {
                        ncomp = scratch.work[to + 3];
                    }
                }
                if x[4] >= ncomp {
                    scratch.txq_bad.push(k as u32);
                }
            }
        }
    }

    let drop_f64 = has_f64_cap && !has_f64_type;
    let drop_il = has_il_cap && !has_il_op;
    let drop_sg = has_sg_cap && !has_sg_use;
    let mut dropped_ids: Vec<u32> = Vec::new();
    for k in 0..first_fn {
        let span = scratch.ins[k];
        let x = &scratch.work[span.off as usize..(span.off + span.len) as usize];
        if (x[0] & 0xffff) == OP_CAPABILITY && span.len >= 2 {
            let c = x[1];
            if ((drop_f64 && c == CAP_FLOAT64)
                || (drop_il && is_interlock_cap(c))
                || (drop_sg && is_subgroup_cap(c)))
                && !dropped_ids.contains(&c)
            {
                dropped_ids.push(c);
            }
        }
    }
    let mut dropped_caps: Vec<String> = dropped_ids.into_iter().map(cap_name_or_id).collect();
    dropped_caps.sort();

    // Match Python ID order: tiny, then NMax r's, then one.
    let add_tiny = !scratch.rsq_sites.is_empty() && tiny_id == 0;
    let add_one = !scratch.txq_bad.is_empty() && one_id == 0;
    let mut new_bound = bound;
    if add_tiny {
        tiny_id = new_bound;
        new_bound += 1;
    }
    let rsq_id_base = new_bound;
    new_bound += scratch.rsq_sites.len() as u32;
    if add_one {
        one_id = new_bound;
        new_bound += 1;
    }

    let est_cap = in_nwords
        + if add_tiny { 4 } else { 0 }
        + if add_one { 4 } else { 0 }
        + scratch.rsq_sites.len() * 7;
    scratch.mid.clear();
    scratch.mid.reserve(est_cap);
    scratch.mid.extend_from_slice(&scratch.work[..5]);

    for k in 0..first_fn {
        let span = scratch.ins[k];
        let x = &scratch.work[span.off as usize..(span.off + span.len) as usize];
        let op = x[0] & 0xffff;
        if op == OP_CAPABILITY && span.len >= 2 {
            let c = x[1];
            if (drop_f64 && c == CAP_FLOAT64)
                || (drop_il && is_interlock_cap(c))
                || (drop_sg && is_subgroup_cap(c))
            {
                continue;
            }
        } else if drop_il
            && ((op == OP_EXTENSION
                && span.len >= 2
                && spv_str_eq(&x[1..], "SPV_EXT_fragment_shader_interlock"))
                || (op == OP_EXECUTION_MODE && span.len >= 3 && is_interlock_mode(x[2])))
        {
            continue;
        }
        scratch.mid.extend_from_slice(x);
    }

    if add_tiny {
        scratch
            .mid
            .extend_from_slice(&[(4 << 16) | OP_CONSTANT, f32_id, tiny_id, 0x0080_0000]);
    }
    if add_one {
        scratch
            .mid
            .extend_from_slice(&[(4 << 16) | OP_CONSTANT, i32_id, one_id, 1]);
    }

    let mut rsi = 0usize;
    let mut tbi = 0usize;
    let mut n_precise = 0u32;

    for k in first_fn..n_ins {
        let span = scratch.ins[k];
        let x = &scratch.work[span.off as usize..(span.off + span.len) as usize];
        let op = x[0] & 0xffff;

        if rsi < scratch.rsq_sites.len() && scratch.rsq_sites[rsi] == k as u32 {
            let r = rsq_id_base + rsi as u32;
            scratch.mid.extend_from_slice(&[
                (7 << 16) | OP_EXT_INST,
                f32_id,
                r,
                glsl_id,
                GLSL_NMAX,
                x[5],
                tiny_id,
                x[0],
                x[1],
                x[2],
                x[3],
                x[4],
                r,
            ]);
            rsi += 1;
            continue;
        }
        if tbi < scratch.txq_bad.len() && scratch.txq_bad[tbi] == k as u32 {
            scratch
                .mid
                .extend_from_slice(&[(4 << 16) | OP_COPY_OBJECT, x[1], x[2], one_id]);
            tbi += 1;
            continue;
        }

        let dst_start = scratch.mid.len();
        scratch.mid.extend_from_slice(x);
        if op == OP_EXT_INST
            && span.len >= 5
            && x[3] < bound
            && (scratch.pre_flags[x[3] as usize] & PF_GLSL) != 0
        {
            if let Some(new_ext) = glsl_precise_op(x[4]) {
                let ty = x[1];
                let mut is_flt = false;
                if ty < bound && scratch.type_off[ty as usize] != 0 {
                    let to = scratch.type_off[ty as usize] as usize;
                    let t0 = scratch.work[to];
                    let top = t0 & 0xffff;
                    if top == OP_TYPE_FLOAT {
                        is_flt = true;
                    } else if top == OP_TYPE_VECTOR && (t0 >> 16) >= 3 {
                        let st = scratch.work[to + 2];
                        if st < bound && scratch.type_off[st as usize] != 0 {
                            let so = scratch.type_off[st as usize] as usize;
                            if (scratch.work[so] & 0xffff) == OP_TYPE_FLOAT {
                                is_flt = true;
                            }
                        }
                    }
                }
                if is_flt {
                    scratch.mid[dst_start + 4] = new_ext;
                    n_precise += 1;
                }
            }
        }
    }
    scratch.mid[3] = new_bound;

    let will_promote = do_promote
        && (needs & SPV_NEED_PROMOTE) != 0
        && (needs & (SPV_NEED_LOWER_IMG_OFF | SPV_NEED_SIMPLIFY_HELPER | SPV_NEED_HMMA)) == 0;

    let final_words: Vec<u32> = if will_promote {
        let mid_copy = std::mem::take(&mut scratch.mid);
        match promote_locals_flat(&mid_copy, scratch) {
            PromoteFlatOutcome::Rewritten { words, .. } => {
                needs |= SPV_NEED_PROMOTED_IN_C;
                words
            }
            PromoteFlatOutcome::Unchanged => {
                needs |= SPV_NEED_PROMOTED_IN_C;
                mid_copy
            }
            PromoteFlatOutcome::Fallback => mid_copy,
        }
    } else {
        std::mem::take(&mut scratch.mid)
    };

    scratch.maybe_trim(bsz);

    Some(PrepassWordsResult {
        words: final_words,
        dropped_caps,
        n_precise,
        needs,
    })
}
