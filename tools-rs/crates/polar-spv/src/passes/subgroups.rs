//! Subgroup shuffle-via-LDS (`shuffle_lds`) and HMMA.16816 lowering (`hmma_lds`).

use crate::consts::*;
use crate::error::SpvResult;
use crate::ir::{lit_string, op_word, FxHashMap, FxHashSet, InsSpan, SpvModule};
use crate::passes::promote::promote_locals;
use crate::passes::{ensure_glsl, input_builtin, BlockValues};
use crate::reflect::{find_function_by_name, workgroup_bytes};
use crate::scratch::SpvScratch;

/// Fast read-only check whether a compute shader can trigger [`shuffle_lds`], allowing callers
/// to skip cloning `SpvModule` for the majority of compute shaders that do not need lowering.
pub fn has_shuffle_lds_candidate(m: &SpvModule, shared_max: usize) -> bool {
    if m.model() != Some("cs") {
        return false;
    }
    let has_shuf = m.ins.iter().copied().any(|sp| {
        let x = m.span_words(sp);
        (x[0] & 0xffff) == OP_GROUP_NON_UNIFORM_SHUFFLE
            && x.len() >= 6
            && matches!(m.op(x[1]), Some(OP_TYPE_INT | OP_TYPE_FLOAT))
            && m.type_words(x[1]).and_then(|tw| tw.get(2).copied()) == Some(32)
            && m.consts
                .get(&x[3])
                .is_some_and(|(_, v)| v.as_slice() == [SCOPE_SUBGROUP])
    });
    if !has_shuf {
        return false;
    }
    let ls = m.modes.iter().find_map(|md| {
        (md.len() >= 4 && md[0] == EXEC_MODE_LOCAL_SIZE)
            .then(|| [md[1] as usize, md[2] as usize, md[3] as usize])
    });
    let used = workgroup_bytes(m);
    let (Some(ls), Some(used)) = (ls, used) else {
        return false;
    };
    let total_inv = ls[0].saturating_mul(ls[1]).saturating_mul(ls[2]);
    let words = total_inv.div_ceil(128) * 128;
    used + 8 * words <= shared_max
}

/// Lower 32-bit `OpGroupNonUniformShuffle` in a compute shader through workgroup memory
/// (`DMSH_VK_MOD_SHUFFLE_LDS`). Returns bytes of workgroup memory added (0 if unchanged).
pub fn shuffle_lds(m: &mut SpvModule, shared_max: usize) -> SpvResult<usize> {
    if !has_shuffle_lds_candidate(m, shared_max) {
        return Ok(0);
    }
    let shuf: FxHashSet<InsSpan> = m
        .ins
        .iter()
        .copied()
        .filter(|&sp| {
            let x = m.span_words(sp);
            (x[0] & 0xffff) == OP_GROUP_NON_UNIFORM_SHUFFLE
                && x.len() >= 6
                && matches!(m.op(x[1]), Some(OP_TYPE_INT | OP_TYPE_FLOAT))
                && m.type_words(x[1]).and_then(|tw| tw.get(2).copied()) == Some(32)
                && m.consts
                    .get(&x[3])
                    .is_some_and(|(_, v)| v.as_slice() == [SCOPE_SUBGROUP])
        })
        .collect();
    let ls = m.modes.iter().find_map(|md| {
        (md.len() >= 4 && md[0] == EXEC_MODE_LOCAL_SIZE)
            .then(|| [md[1] as usize, md[2] as usize, md[3] as usize])
    });
    let used = workgroup_bytes(m);
    let (false, Some(ls), Some(used)) = (shuf.is_empty(), ls, used) else {
        return Ok(0);
    };

    let total_inv = ls[0].saturating_mul(ls[1]).saturating_mul(ls[2]);
    let words = total_inv.div_ceil(128) * 128;
    if used + 8 * words > shared_max {
        return Ok(0);
    }

    let u32_ty = m.add_type(OP_TYPE_INT, &[32, 0]);
    let c_2words = m.add_const(u32_ty, (2 * words) as u32);
    let arr = m.add_type(OP_TYPE_ARRAY, &[u32_ty, c_2words]);
    let p_arr = m.add_type(OP_TYPE_POINTER, &[SC_WORKGROUP, arr]);
    let p_u = m.add_type(OP_TYPE_POINTER, &[SC_WORKGROUP, u32_ty]);
    let xs = m.new_id();
    m.insert_decl(&[op_word(4, OP_VARIABLE), p_arr, xs, SC_WORKGROUP]);

    let row_off1 = m.add_const(u32_ty, words as u32);
    let c_scope = m.add_const(u32_ty, SCOPE_SUBGROUP);
    let c_sem = m.add_const(u32_ty, SEM_ACQ_REL_WORKGROUP);
    let sgid = input_builtin(m, BUILTIN_SUBGROUP_ID, u32_ty)?;
    let sgsz = input_builtin(m, BUILTIN_SUBGROUP_SIZE, u32_ty)?;
    let sgl = input_builtin(m, BUILTIN_SUBGROUP_LOCAL_INVOCATION_ID, u32_ty)?;

    if !m.caps.contains(&CAP_GROUP_NON_UNIFORM) {
        let at = m
            .ins
            .iter()
            .rposition(|&sp| (m.words[sp.off as usize] & 0xffff) == OP_CAPABILITY)
            .unwrap_or(0);
        let sp = m.push_words(&[op_word(2, OP_CAPABILITY), CAP_GROUP_NON_UNIFORM]);
        m.ins.insert(at + 1, sp);
    }
    let nm = lit_string("dm_shuffle_rows");
    let nm_at = m
        .ins
        .iter()
        .position(|&sp| matches!(m.words[sp.off as usize] & 0xffff, OP_NAME | OP_DECORATE))
        .unwrap_or(0);
    let mut nm_inst = Vec::with_capacity(2 + nm.len());
    nm_inst.push(op_word(2 + nm.len(), OP_NAME));
    nm_inst.push(xs);
    nm_inst.extend_from_slice(&nm);
    let nm_sp = m.push_words(&nm_inst);
    m.ins.insert(nm_at, nm_sp);

    let barrier_words = [op_word(4, OP_CONTROL_BARRIER), c_scope, c_scope, c_sem];
    m.reindex();

    // Compute transitive set of functions that perform a shuffle exchange.
    let mut calls: FxHashMap<u32, (bool, FxHashSet<u32>)> = FxHashMap::default();
    let mut cur_fn: Option<u32> = None;
    for &sp in &m.ins {
        let x = m.span_words(sp);
        let op = x[0] & 0xffff;
        if op == OP_FUNCTION && x.len() >= 3 {
            cur_fn = Some(x[2]);
            calls.insert(x[2], (false, FxHashSet::default()));
        } else if op == OP_GROUP_NON_UNIFORM_SHUFFLE && shuf.contains(&sp) {
            if let Some(f) = cur_fn {
                if let Some(entry) = calls.get_mut(&f) {
                    entry.0 = true;
                }
            }
        } else if op == OP_FUNCTION_CALL && x.len() >= 4 {
            if let Some(f) = cur_fn {
                if let Some(entry) = calls.get_mut(&f) {
                    entry.1.insert(x[3]);
                }
            }
        }
    }
    let mut exch: FxHashSet<u32> = calls
        .iter()
        .filter_map(|(&f, (h, _))| h.then_some(f))
        .collect();
    loop {
        let more: Vec<u32> = calls
            .iter()
            .filter_map(|(&f, (_, cs))| {
                (!exch.contains(&f) && cs.iter().any(|c| exch.contains(c))).then_some(f)
            })
            .collect();
        if more.is_empty() {
            break;
        }
        exch.extend(more);
    }

    let old_ins = std::mem::take(&mut m.ins);
    let mut out: Vec<InsSpan> = Vec::with_capacity(old_ins.len() + shuf.len() * 16);
    let mut trail: Vec<usize> = Vec::new();
    let mut bv = BlockValues::new();
    let mut rows: [Option<u32>; 2] = [None, None];
    let mut dirty = [false, false];
    let mut last: Option<usize> = None;

    let close = |trail: &mut Vec<usize>,
                 rows: &mut [Option<u32>; 2],
                 dirty: &mut [bool; 2],
                 last: &mut Option<usize>| {
        if let Some(pos) = *last {
            trail.push(pos);
        }
        *rows = [None, None];
        *dirty = [false, false];
        *last = None;
    };

    let em = |m: &mut SpvModule, out: &mut Vec<InsSpan>, op: u32, ty: u32, ops: &[u32]| -> u32 {
        let r = m.new_id();
        let mut buf = Vec::with_capacity(3 + ops.len());
        buf.push(op_word(3 + ops.len(), op));
        buf.push(ty);
        buf.push(r);
        buf.extend_from_slice(ops);
        out.push(m.push_words(&buf));
        r
    };

    for sp in old_ins {
        let x_vec = m.span_words(sp).to_vec();
        let op = x_vec[0] & 0xffff;
        if op == OP_LABEL
            || op == OP_FUNCTION_END
            || (op == OP_FUNCTION_CALL && x_vec.len() >= 4 && exch.contains(&x_vec[3]))
        {
            close(&mut trail, &mut rows, &mut dirty, &mut last);
        }
        bv.see(m, &x_vec);
        if op != OP_GROUP_NON_UNIFORM_SHUFFLE || !shuf.contains(&sp) {
            out.push(sp);
            continue;
        }

        let key = bv.val_num(x_vec[4]);
        let existing_row = [0usize, 1].into_iter().find(|&r| rows[r] == Some(key));
        let ld_sgid = em(m, &mut out, OP_LOAD, u32_ty, &[sgid]);
        let ld_sgsz = em(m, &mut out, OP_LOAD, u32_ty, &[sgsz]);
        let sg = em(m, &mut out, OP_IMUL, u32_ty, &[ld_sgid, ld_sgsz]);

        let (row, base) = if let Some(r) = existing_row {
            let base = if r == 0 {
                sg
            } else {
                em(m, &mut out, OP_IADD, u32_ty, &[sg, row_off1])
            };
            (r, base)
        } else {
            let mut clean: Vec<usize> = [0usize, 1].into_iter().filter(|&r| !dirty[r]).collect();
            if clean.is_empty() {
                if let Some(pos) = last {
                    trail.push(pos);
                }
                clean = vec![0, 1];
            }
            let r = clean
                .iter()
                .copied()
                .find(|&r| rows[r].is_none())
                .unwrap_or(clean[0]);
            let base = if r == 0 {
                sg
            } else {
                em(m, &mut out, OP_IADD, u32_ty, &[sg, row_off1])
            };
            let v = if x_vec[1] == u32_ty {
                x_vec[4]
            } else {
                em(m, &mut out, OP_BITCAST, u32_ty, &[x_vec[4]])
            };
            let ld_sgl = em(m, &mut out, OP_LOAD, u32_ty, &[sgl]);
            let st_idx = em(m, &mut out, OP_IADD, u32_ty, &[base, ld_sgl]);
            let st_ptr = em(m, &mut out, OP_ACCESS_CHAIN, p_u, &[xs, st_idx]);
            out.push(m.push_words(&[op_word(3, OP_STORE), st_ptr, v]));
            out.push(m.push_words(&barrier_words));
            rows[r] = Some(key);
            dirty = [false, false];
            (r, base)
        };
        dirty[row] = true;
        let rd_idx = em(m, &mut out, OP_IADD, u32_ty, &[base, x_vec[5]]);
        let rd_ptr = em(m, &mut out, OP_ACCESS_CHAIN, p_u, &[xs, rd_idx]);
        let r = em(m, &mut out, OP_LOAD, u32_ty, &[rd_ptr]);
        let conv_op = if x_vec[1] == u32_ty {
            OP_COPY_OBJECT
        } else {
            OP_BITCAST
        };
        out.push(m.push_words(&[op_word(4, conv_op), x_vec[1], x_vec[2], r]));
        last = Some(out.len());
    }

    trail.sort_unstable();
    trail.dedup();
    for k in trail.into_iter().rev() {
        let bsp = m.push_words(&barrier_words);
        out.insert(k, bsp);
    }

    m.ins = out;
    m.reindex();
    Ok(8 * words)
}

/// Reflected metadata for the translator's `dmsh_hmma16816_f16` helper function.
#[derive(Debug, Clone)]
pub struct HmmaHelper {
    pub fid: u32,
    pub i32_ty: u32,
    pub u32_ty: u32,
    pub scratch: u32,
    pub barrier: Vec<Vec<u32>>,
}

/// Detect the translator's `dmsh_hmma16816_f16` helper when it matches the expected shape.
pub fn hmma_helper(m: &SpvModule) -> SpvResult<Option<HmmaHelper>> {
    let Some(fid) = find_function_by_name(m, HMMA_NAME) else {
        return Ok(None);
    };
    let (a, e) = m.function_range(fid)?;
    let i32_ty = m.ins_words(a)[1];
    if m.int_type(i32_ty) != Some((32, 1)) {
        return Ok(None);
    }
    let params: Vec<&[u32]> = m.ins[a + 1..e]
        .iter()
        .map(|&sp| m.span_words(sp))
        .filter(|x| (x[0] & 0xffff) == OP_FUNCTION_PARAMETER)
        .collect();
    if params.len() != 11 {
        return Ok(None);
    }
    for p in &params {
        let ok = m
            .type_words(p[1])
            .is_some_and(|tw| tw.len() >= 4 && tw[2] == SC_FUNCTION && tw[3] == i32_ty);
        if !ok {
            return Ok(None);
        }
    }

    let body = &m.ins[a + 1 + params.len()..e];
    let label_cnt = body
        .iter()
        .filter(|&&sp| (m.words[sp.off as usize] & 0xffff) == OP_LABEL)
        .count();
    if label_cnt != 1 {
        return Ok(None);
    }
    let chains: Vec<&[u32]> = body
        .iter()
        .map(|&sp| m.span_words(sp))
        .filter(|x| matches!(x[0] & 0xffff, OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN))
        .collect();
    if chains.len() != 8 + 64 {
        return Ok(None);
    }
    let scratch = chains[0][3];
    if chains.iter().any(|x| x[3] != scratch) {
        return Ok(None);
    }
    let pwu = chains[0][1];
    if m.vars.get(&scratch).map(|&(_, sc)| sc) != Some(SC_WORKGROUP)
        || m.type_words(pwu).and_then(|tw| tw.get(2).copied()) != Some(SC_WORKGROUP)
    {
        return Ok(None);
    }
    let u32_ty = m.pointee(pwu)?.1;
    let scratch_ptr = m.vars.get(&scratch).map(|&(p, _)| p).unwrap_or(0);
    let arr = m.pointee(scratch_ptr)?.1;
    if m.int_type(u32_ty) != Some((32, 0)) || m.op(arr) != Some(OP_TYPE_ARRAY) {
        return Ok(None);
    }
    let arr_words = match m.type_words(arr) {
        Some(w) if w.len() >= 4 => [w[2], w[3]],
        _ => return Ok(None),
    };
    let arr_len = m
        .consts
        .get(&arr_words[1])
        .and_then(|(_, v)| v.first().copied())
        .unwrap_or(1);
    if arr_words[0] != u32_ty || !arr_len.is_multiple_of(4) {
        return Ok(None);
    }

    // Verify scratch array is used solely by the helper.
    for (k, &sp) in m.ins.iter().enumerate() {
        if (a..=e).contains(&k) {
            continue;
        }
        let x = m.span_words(sp);
        let op = x[0] & 0xffff;
        if matches!(op, OP_NAME | OP_DECORATE | OP_VARIABLE) || (19..=52).contains(&op) {
            continue;
        }
        if x[1..].contains(&scratch) {
            return Ok(None);
        }
    }

    let mut groups: Vec<Vec<Vec<u32>>> = Vec::new();
    let mut in_group = false;
    for &sp in body {
        let x = m.span_words(sp);
        if matches!(x[0] & 0xffff, OP_CONTROL_BARRIER | OP_MEMORY_BARRIER) {
            if !in_group {
                groups.push(Vec::new());
                in_group = true;
            }
            if let Some(last_g) = groups.last_mut() {
                last_g.push(x.to_vec());
            }
        } else {
            in_group = false;
        }
    }
    if groups.len() != 2 || groups[0] != groups[1] {
        return Ok(None);
    }

    Ok(Some(HmmaHelper {
        fid,
        i32_ty,
        u32_ty,
        scratch,
        barrier: groups.swap_remove(0),
    }))
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum TileKey {
    A([u32; 6]),
    B([u32; 4]),
}

type TileRows = [[(u32, u32); 8]; 2];

/// Lower calls to `dmsh_hmma16816_f16` inline with uvec4 LDS gathers and Belady-bounded tile
/// caching (`HMMA_KEEP = 2`), remove the helper, and run `promote_locals`.
pub fn hmma_lds(
    m: &mut SpvModule,
    keep: Option<usize>,
    scratch_arena: &mut SpvScratch,
) -> SpvResult<usize> {
    if let Some(needs) = m.needs {
        if (needs & SPV_NEED_HMMA) == 0 {
            return Ok(0);
        }
    }
    let Some(h) = hmma_helper(m)? else {
        return Ok(0);
    };
    let keep = keep.unwrap_or(HMMA_KEEP);
    let (fid, i32_ty, u32_ty, scratch) = (h.fid, h.i32_ty, h.u32_ty, h.scratch);

    let glsl = ensure_glsl(m)?;
    let f32_ty = m.add_type(OP_TYPE_FLOAT, &[32]);
    let v2f = m.add_type(OP_TYPE_VECTOR, &[f32_ty, 2]);
    let uv4 = m.add_type(OP_TYPE_VECTOR, &[u32_ty, 4]);

    let scratch_ptr = m.vars.get(&scratch).map(|&(p, _)| p).unwrap_or(0);
    let scratch_arr = m.pointee(scratch_ptr)?.1;
    let arr_len_id = m.type_words(scratch_arr).map(|tw| tw[3]).unwrap_or(0);
    let n = m
        .consts
        .get(&arr_len_id)
        .and_then(|(_, v)| v.first().copied())
        .unwrap_or(0);
    let c_n4 = m.add_const(u32_ty, n / 4);
    let arr4 = m.add_type(OP_TYPE_ARRAY, &[uv4, c_n4]);
    let p_arr4 = m.add_type(OP_TYPE_POINTER, &[SC_WORKGROUP, arr4]);
    let p_uv4 = m.add_type(OP_TYPE_POINTER, &[SC_WORKGROUP, uv4]);
    let p_u = m.add_type(OP_TYPE_POINTER, &[SC_WORKGROUP, u32_ty]);

    if let Some(k) = m.ins.iter().position(|&sp| {
        let x = m.span_words(sp);
        (x[0] & 0xffff) == OP_VARIABLE && x.len() >= 3 && x[2] == scratch
    }) {
        let sp = m.ins.remove(k);
        m.span_words_mut(sp)[1] = p_arr4;
        let at = m.first_fn_index();
        m.ins.insert(at, sp);
    }

    let ci1 = m.add_const(i32_ty, 1);
    let ci2 = m.add_const(i32_ty, 2);
    let ci3 = m.add_const(i32_ty, 3);
    let ci8 = m.add_const(i32_ty, 8);
    let ci32 = m.add_const(i32_ty, 32);
    let _cu0 = m.add_const(u32_ty, 0);
    let cu1 = m.add_const(u32_ty, 1);
    m.reindex();

    let other_fns: Vec<u32> = m
        .ins
        .iter()
        .filter_map(|&sp| {
            let x = m.span_words(sp);
            ((x[0] & 0xffff) == OP_FUNCTION && x.len() >= 3 && x[2] != fid).then(|| x[2])
        })
        .collect();

    let mut calls = 0usize;

    for f in other_fns {
        let (a, e) = m.function_range(f)?;
        let fn_body: Vec<InsSpan> = m.ins[a..=e].to_vec();

        // Pass 1: record tile keys for every HMMA call in order.
        let mut seq: Vec<(TileKey, TileKey)> = Vec::new();
        let mut bv = BlockValues::new();
        for &sp in &fn_body {
            let x = m.span_words(sp);
            if (x[0] & 0xffff) == OP_FUNCTION_CALL && x.len() >= 15 && x[3] == fid {
                let mut k = [0u32; 10];
                for (idx, slot) in k.iter_mut().enumerate() {
                    *slot = bv.key_of_var(x[4 + idx]);
                }
                let ka = TileKey::A([k[0], k[1], k[2], k[3], k[4], k[5]]);
                let kb = TileKey::B([k[0], k[1], k[6], k[7]]);
                seq.push((ka, kb));
                bv.see_synthetic_store(x[14], seq.len());
            } else {
                bv.see(m, x);
            }
        }

        let mut uses: FxHashMap<TileKey, Vec<usize>> = FxHashMap::default();
        for (i, (ka, kb)) in seq.iter().enumerate() {
            uses.entry(ka.clone()).or_default().push(i);
            uses.entry(kb.clone()).or_default().push(i);
        }

        // Pass 2: emit lowered code.
        let mut out: Vec<InsSpan> = Vec::with_capacity(fn_body.len() + seq.len() * 120);
        let mut bv = BlockValues::new();
        // Ordered cache preserving insertion order for Python-identical Belady tie-breaking.
        let mut cache: Vec<(TileKey, TileRows)> = Vec::new();
        let mut ci = 0usize;

        let em =
            |m: &mut SpvModule, out: &mut Vec<InsSpan>, op: u32, ty: u32, ops: &[u32]| -> u32 {
                let r = m.new_id();
                let mut buf = Vec::with_capacity(3 + ops.len());
                buf.push(op_word(3 + ops.len(), op));
                buf.push(ty);
                buf.push(r);
                buf.extend_from_slice(ops);
                out.push(m.push_words(&buf));
                r
            };

        for sp in fn_body {
            let x_vec = m.span_words(sp).to_vec();
            let op = x_vec[0] & 0xffff;
            if op == OP_LABEL {
                cache.clear();
            }
            if !(op == OP_FUNCTION_CALL && x_vec.len() >= 15 && x_vec[3] == fid) {
                bv.see(m, &x_vec);
                out.push(sp);
                continue;
            }
            let args = &x_vec[4..15];
            let (ref ka, ref kb) = seq[ci];
            let need_a = !cache.iter().any(|(k, _)| k == ka);
            let need_b = !cache.iter().any(|(k, _)| k == kb);

            if need_a || need_b {
                let lane = em(m, &mut out, OP_LOAD, i32_ty, &[args[0]]);
                let bse = em(m, &mut out, OP_LOAD, i32_ty, &[args[1]]);
                let g = em(m, &mut out, OP_SHR_LOGICAL, i32_ty, &[lane, ci2]);
                let t = em(m, &mut out, OP_BITWISE_AND, i32_ty, &[lane, ci3]);
                let b4 = em(m, &mut out, OP_SHR_LOGICAL, i32_ty, &[bse, ci2]);
                let vi = em(m, &mut out, OP_SHR_LOGICAL, i32_ty, &[t, ci1]);
                let t_and_1 = em(m, &mut out, OP_BITWISE_AND, i32_ty, &[t, ci1]);
                let t_shl = em(m, &mut out, OP_SHL_LOGICAL, i32_ty, &[t_and_1, ci1]);
                let c0 = em(m, &mut out, OP_BITCAST, u32_ty, &[t_shl]);
                let c1 = em(m, &mut out, OP_IADD, u32_ty, &[c0, cu1]);

                let row_a = |m: &mut SpvModule, out: &mut Vec<InsSpan>, r: u32| -> u32 {
                    let sh = em(m, out, OP_SHL_LOGICAL, i32_ty, &[r, ci1]);
                    em(m, out, OP_IADD, i32_ty, &[b4, sh])
                };
                let row_b = |m: &mut SpvModule, out: &mut Vec<InsSpan>, c: u32| -> u32 {
                    let sh = em(m, out, OP_SHL_LOGICAL, i32_ty, &[c, ci1]);
                    let s32 = em(m, out, OP_IADD, i32_ty, &[ci32, sh]);
                    em(m, out, OP_IADD, i32_ty, &[b4, s32])
                };
                let st = |m: &mut SpvModule, out: &mut Vec<InsSpan>, row: u32, w0: u32, w1: u32| {
                    let v4_idx = em(m, out, OP_IADD, i32_ty, &[row, vi]);
                    for (comp, w) in [(c0, w0), (c1, w1)] {
                        let ptr = em(m, out, OP_ACCESS_CHAIN, p_u, &[scratch, v4_idx, comp]);
                        let bc = em(m, out, OP_BITCAST, u32_ty, &[w]);
                        out.push(m.push_words(&[op_word(3, OP_STORE), ptr, bc]));
                    }
                };

                let g8 = em(m, &mut out, OP_IADD, i32_ty, &[g, ci8]);
                if need_a {
                    let ra_g = row_a(m, &mut out, g);
                    let a2 = em(m, &mut out, OP_LOAD, i32_ty, &[args[2]]);
                    let a4 = em(m, &mut out, OP_LOAD, i32_ty, &[args[4]]);
                    st(m, &mut out, ra_g, a2, a4);
                    let ra_g8 = row_a(m, &mut out, g8);
                    let a3 = em(m, &mut out, OP_LOAD, i32_ty, &[args[3]]);
                    let a5 = em(m, &mut out, OP_LOAD, i32_ty, &[args[5]]);
                    st(m, &mut out, ra_g8, a3, a5);
                }
                if need_b {
                    let rb_g = row_b(m, &mut out, g);
                    let a6 = em(m, &mut out, OP_LOAD, i32_ty, &[args[6]]);
                    let a7 = em(m, &mut out, OP_LOAD, i32_ty, &[args[7]]);
                    st(m, &mut out, rb_g, a6, a7);
                }
                for b in &h.barrier {
                    out.push(m.push_words(b));
                }

                let ld_row =
                    |m: &mut SpvModule, out: &mut Vec<InsSpan>, r0: u32| -> [(u32, u32); 8] {
                        let mut w = [0u32; 8];
                        for p in 0..2usize {
                            let r_idx = if p != 0 {
                                em(m, out, OP_IADD, i32_ty, &[r0, ci1])
                            } else {
                                r0
                            };
                            let ac = em(m, out, OP_ACCESS_CHAIN, p_uv4, &[scratch, r_idx]);
                            let v4_val = em(m, out, OP_LOAD, uv4, &[ac]);
                            for c in 0..4usize {
                                w[p * 4 + c] =
                                    em(m, out, OP_COMPOSITE_EXTRACT, u32_ty, &[v4_val, c as u32]);
                            }
                        }
                        let mut unpacked = [0u32; 8];
                        for kw in 0..8usize {
                            let word_id = w[2 * (kw % 4) + kw / 4];
                            unpacked[kw] = em(
                                m,
                                out,
                                OP_EXT_INST,
                                v2f,
                                &[glsl, GLSL_UNPACK_HALF_2X16, word_id],
                            );
                        }
                        let mut pairs = [(0u32, 0u32); 8];
                        for kw in 0..8usize {
                            let lo = em(m, out, OP_COMPOSITE_EXTRACT, f32_ty, &[unpacked[kw], 0]);
                            let hi = em(m, out, OP_COMPOSITE_EXTRACT, f32_ty, &[unpacked[kw], 1]);
                            pairs[kw] = (lo, hi);
                        }
                        pairs
                    };

                if need_a {
                    let r0 = row_a(m, &mut out, g);
                    let row0 = ld_row(m, &mut out, r0);
                    let r1 = row_a(m, &mut out, g8);
                    let row1 = ld_row(m, &mut out, r1);
                    cache.push((ka.clone(), [row0, row1]));
                }
                if need_b {
                    let t2 = em(m, &mut out, OP_SHL_LOGICAL, i32_ty, &[t, ci1]);
                    let r0 = row_b(m, &mut out, t2);
                    let row0 = ld_row(m, &mut out, r0);
                    let t2p1 = em(m, &mut out, OP_IADD, i32_ty, &[t2, ci1]);
                    let r1 = row_b(m, &mut out, t2p1);
                    let row1 = ld_row(m, &mut out, r1);
                    cache.push((kb.clone(), [row0, row1]));
                }
                for b in &h.barrier {
                    out.push(m.push_words(b));
                }
            }

            let tile_a = cache
                .iter()
                .find_map(|(k, v)| (k == ka).then_some(*v))
                .unwrap_or([[(0, 0); 8]; 2]);
            let tile_b = cache
                .iter()
                .find_map(|(k, v)| (k == kb).then_some(*v))
                .unwrap_or([[(0, 0); 8]; 2]);

            let mut d = [0u32; 2];
            for (q, d_slot) in d.iter_mut().enumerate() {
                let c_ld = em(m, &mut out, OP_LOAD, i32_ty, &[args[8 + q]]);
                let c_u = em(m, &mut out, OP_BITCAST, u32_ty, &[c_ld]);
                let cv = em(
                    m,
                    &mut out,
                    OP_EXT_INST,
                    v2f,
                    &[glsl, GLSL_UNPACK_HALF_2X16, c_u],
                );
                let mut acc = [
                    em(m, &mut out, OP_COMPOSITE_EXTRACT, f32_ty, &[cv, 0]),
                    em(m, &mut out, OP_COMPOSITE_EXTRACT, f32_ty, &[cv, 1]),
                ];
                for j in 0..2usize {
                    for kw in 0..8usize {
                        acc[j] = em(
                            m,
                            &mut out,
                            OP_EXT_INST,
                            f32_ty,
                            &[glsl, GLSL_FMA, tile_a[q][kw].0, tile_b[j][kw].0, acc[j]],
                        );
                        acc[j] = em(
                            m,
                            &mut out,
                            OP_EXT_INST,
                            f32_ty,
                            &[glsl, GLSL_FMA, tile_a[q][kw].1, tile_b[j][kw].1, acc[j]],
                        );
                    }
                }
                let cc = em(m, &mut out, OP_COMPOSITE_CONSTRUCT, v2f, &[acc[0], acc[1]]);
                let pk = em(
                    m,
                    &mut out,
                    OP_EXT_INST,
                    u32_ty,
                    &[glsl, GLSL_PACK_HALF_2X16, cc],
                );
                *d_slot = em(m, &mut out, OP_BITCAST, i32_ty, &[pk]);
            }

            let st_out = [op_word(3, OP_STORE), args[10], d[1]];
            out.push(m.push_words(&st_out));
            bv.see(m, &st_out);
            out.push(m.push_words(&[op_word(4, OP_COPY_OBJECT), i32_ty, x_vec[2], d[0]]));

            // Belady eviction: keep at most `keep` tiles needed soonest.
            let mut next_uses: Vec<(usize, usize)> = Vec::new();
            for (pos, (q, _)) in cache.iter().enumerate() {
                if let Some(nu) = uses
                    .get(q)
                    .and_then(|u| u.iter().copied().find(|&j| j > ci))
                {
                    next_uses.push((pos, nu));
                }
            }
            next_uses.sort_by_key(|&(_, nu)| nu);
            let keep_positions: FxHashSet<usize> =
                next_uses.into_iter().take(keep).map(|(p, _)| p).collect();
            let mut new_cache = Vec::with_capacity(keep_positions.len());
            for (pos, entry) in cache.into_iter().enumerate() {
                if keep_positions.contains(&pos) {
                    new_cache.push(entry);
                }
            }
            cache = new_cache;

            calls += 1;
            ci += 1;
        }
        m.ins.splice(a..=e, out);
    }

    // Remove the HMMA helper function and its names/decorations.
    let (a, e) = m.function_range(fid)?;
    let mut gone = FxHashSet::default();
    for &sp in &m.ins[a..=e] {
        let x = m.span_words(sp);
        let op = x[0] & 0xffff;
        if op == OP_LABEL && x.len() >= 2 {
            gone.insert(x[1]);
        } else if x.len() > 2 && !is_no_result_op(op) {
            gone.insert(x[2]);
        }
    }
    m.ins.drain(a..=e);
    m.retain_ins(|x| {
        !(matches!(x[0] & 0xffff, OP_NAME | OP_DECORATE) && x.len() >= 2 && gone.contains(&x[1]))
    });
    m.reindex();
    m.needs = None;
    promote_locals(m, scratch_arena)?;
    Ok(calls)
}
