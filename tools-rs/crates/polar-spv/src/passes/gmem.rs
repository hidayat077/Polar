//! Raw global memory load caching pass (`cache_raw_loads`).
//!
//! Replaces runs of up to 4 consecutive calls to a GlobalToStorage raw load helper with a
//! generated cached loader function keeping the last matched GMEM_MAP pool entry in six
//! `Private` u32 variables.

use std::collections::{BTreeSet, HashSet};

use crate::ir::{FxHashMap, FxHashSet};

use crate::consts::*;
use crate::error::SpvResult;
use crate::ir::{op_word, InsSpan, OrderedMap, SpvModule};

struct RawLoadHelper {
    lo: u32,
    hi: u32,
    table: u32,
    tptr: u32,
    ity: u32,
    word: u32,
    pptr: u32,
    member: Option<(u32, u32)>,
    mem: Vec<u32>,
}

struct CachedLoadTypes {
    bool_ty: u32,
    u32_ty: u32,
    v2: u32,
    v4: u32,
    u64_ty: u32,
    z4: u32,
    u_consts: FxHashMap<u32, u32>,
}

type AddrKey = (u32, u32, u32);
type RunCall = (usize, InsSpan, Option<AddrKey>);

fn store_class(m: &SpvModule, defs: &FxHashMap<u32, InsSpan>, mut p: u32) -> Option<u32> {
    while let Some(&sp) = defs.get(&p) {
        let x = m.span_words(sp);
        if matches!(
            x[0] & 0xffff,
            OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN | OP_COPY_OBJECT
        ) && x.len() >= 4
        {
            p = x[3];
        } else {
            break;
        }
    }
    m.vars.get(&p).map(|&(_, sc)| sc)
}

fn raw_load_helper(
    m: &SpvModule,
    f: u32,
    tables: &HashSet<u32>,
) -> SpvResult<Option<RawLoadHelper>> {
    let (a, e) = m.function_range(f)?;
    let body = &m.ins[a..=e];
    if body.len() < 4 {
        return Ok(None);
    }
    let rty = m.span_words(body[0])[1];
    let params: Vec<&[u32]> = body[1..3]
        .iter()
        .map(|&sp| m.span_words(sp))
        .filter(|x| (x[0] & 0xffff) == OP_FUNCTION_PARAMETER)
        .collect();
    if params.len() != 2 || (m.words[body[3].off as usize] & 0xffff) == OP_FUNCTION_PARAMETER {
        return Ok(None);
    }
    let (lo_ty, hi_ty) = (params[0][1], params[1][1]);
    for t in [rty, lo_ty, hi_ty] {
        if m.int_type(t).map(|(w, _)| w) != Some(32) {
            return Ok(None);
        }
    }

    let cu: Vec<InsSpan> = body
        .iter()
        .copied()
        .filter(|&sp| (m.words[sp.off as usize] & 0xffff) == OP_CONVERT_U_TO_PTR)
        .collect();
    if cu.len() != 1 {
        return Ok(None);
    }
    let cu_sp = cu[0];
    let (cu_pptr, cu_res) = {
        let x = m.span_words(cu_sp);
        (x[1], x[2])
    };
    let (sc, mut pt) = m.pointee(cu_pptr)?;
    if sc != SC_PHYSICAL_STORAGE_BUFFER {
        return Ok(None);
    }

    let mut ptr = cu_res;
    let mut member = None;
    if m.op(pt) == Some(OP_TYPE_STRUCT) {
        let uses: Vec<InsSpan> = body
            .iter()
            .copied()
            .filter(|&sp| sp != cu_sp && m.span_words(sp)[1..].contains(&ptr))
            .collect();
        if uses.len() != 1 {
            return Ok(None);
        }
        let u0 = m.span_words(uses[0]);
        if (u0[0] & 0xffff) != OP_ACCESS_CHAIN
            || u0.len() != 5
            || u0[3] != ptr
            || !m
                .consts
                .get(&u0[4])
                .is_some_and(|(_, v)| v.as_slice() == [0])
        {
            return Ok(None);
        }
        member = Some((u0[1], u0[4]));
        ptr = u0[2];
        pt = m.pointee(u0[1])?.1;
    }
    if m.int_type(pt).map(|(w, _)| w) != Some(32) {
        return Ok(None);
    }

    let uses: Vec<InsSpan> = body
        .iter()
        .copied()
        .filter(|&sp| {
            let x = m.span_words(sp);
            x[1..].contains(&ptr) && x.get(2).copied() != Some(ptr)
        })
        .collect();
    if uses.len() != 1 {
        return Ok(None);
    }
    let load_w = m.span_words(uses[0]);
    if (load_w[0] & 0xffff) != OP_LOAD || load_w.len() < 4 || load_w[3] != ptr {
        return Ok(None);
    }
    let load_res = load_w[2];
    let load_mem = load_w[4..].to_vec();

    let mut defs: FxHashMap<u32, InsSpan> = FxHashMap::default();
    for &sp in body {
        let x = m.span_words(sp);
        let op = x[0] & 0xffff;
        if x.len() > 2 && !is_no_result_op(op) && op != OP_LABEL {
            defs.insert(x[2], sp);
        }
    }

    for &sp in body {
        let x = m.span_words(sp);
        let op = x[0] & 0xffff;
        if is_run_breaker(op)
            || op == OP_FUNCTION_CALL
            || (op == OP_STORE
                && !matches!(store_class(m, &defs, x[1]), Some(SC_FUNCTION | SC_PRIVATE)))
        {
            return Ok(None);
        }
    }

    let chains: Vec<InsSpan> = body
        .iter()
        .copied()
        .filter(|&sp| {
            let x = m.span_words(sp);
            (x[0] & 0xffff) == OP_ACCESS_CHAIN && x.len() >= 4 && tables.contains(&x[3])
        })
        .collect();
    if chains.is_empty() {
        return Ok(None);
    }
    let first_table = m.span_words(chains[0])[3];
    if chains.iter().any(|&sp| {
        let x = m.span_words(sp);
        x[3] != first_table
            || x.len() != 6
            || !m
                .consts
                .get(&x[4])
                .is_some_and(|(_, v)| v.as_slice() == [0])
    }) {
        return Ok(None);
    }

    let tptr = m.span_words(chains[0])[1];
    let (tsc, tword) = m.pointee(tptr)?;
    if !matches!(tsc, SC_UNIFORM | SC_STORAGE_BUFFER)
        || m.int_type(tword).map(|(w, _)| w) != Some(32)
    {
        return Ok(None);
    }

    let bits_of = |mut v: u32| -> u32 {
        while let Some(&sp) = defs.get(&v) {
            let x = m.span_words(sp);
            if matches!(x[0] & 0xffff, OP_BITCAST | OP_COPY_OBJECT) && x.len() >= 4 {
                v = x[3];
            } else {
                break;
            }
        }
        v
    };
    let is_zero = |v: u32| -> bool {
        if m.consts
            .get(&v)
            .is_some_and(|(_, vals)| vals.as_slice() == [0])
        {
            return true;
        }
        m.ins[..a].iter().any(|&sp| {
            let x = m.span_words(sp);
            (x[0] & 0xffff) == OP_CONSTANT_NULL && x.len() >= 3 && x[2] == v
        })
    };
    let rets: Vec<u32> = body
        .iter()
        .filter_map(|&sp| {
            let x = m.span_words(sp);
            ((x[0] & 0xffff) == OP_RETURN_VALUE && x.len() >= 2).then(|| x[1])
        })
        .collect();
    if rets.is_empty()
        || rets.iter().any(|&v| bits_of(v) != load_res && !is_zero(v))
        || !rets.iter().any(|&v| bits_of(v) == load_res)
    {
        return Ok(None);
    }

    let Some(&(ity, _)) = m.consts.get(&m.span_words(chains[0])[4]) else {
        return Ok(None);
    };
    Ok(Some(RawLoadHelper {
        lo: lo_ty,
        hi: hi_ty,
        table: first_table,
        tptr,
        ity,
        word: pt,
        pptr: cu_pptr,
        member,
        mem: load_mem,
    }))
}

#[allow(clippy::too_many_arguments)]
fn cached_load_fn(
    m: &mut SpvModule,
    h: &RawLoadHelper,
    n: usize,
    cache: &[u32; 6],
    t: &CachedLoadTypes,
) -> SpvResult<u32> {
    let mut ins: Vec<InsSpan> = Vec::with_capacity(180);
    let bty = t.bool_ty;
    let u32_ty = t.u32_ty;
    let v2 = t.v2;
    let v4 = t.v4;
    let u64_ty = t.u64_ty;
    let z4 = t.z4;
    let u = &t.u_consts;
    let ity = h.ity;
    let tptr = h.tptr;
    let table = h.table;
    let tword_ty = m.pointee(tptr)?.1;

    let mut ic: FxHashMap<u32, u32> = FxHashMap::default();
    for v in [0u32, 1, 2, 3, 4, 5, 6, 7, 8, 4096] {
        ic.insert(v, m.add_const(ity, v));
    }

    let emit_op = |m: &mut SpvModule, ins: &mut Vec<InsSpan>, o: u32, w: &[u32]| {
        let mut buf = Vec::with_capacity(1 + w.len());
        buf.push(op_word(1 + w.len(), o));
        buf.extend_from_slice(w);
        ins.push(m.push_words(&buf));
    };
    let emit_val = |m: &mut SpvModule, ins: &mut Vec<InsSpan>, o: u32, ty: u32, w: &[u32]| -> u32 {
        let r = m.new_id();
        let mut buf = Vec::with_capacity(3 + w.len());
        buf.push(op_word(3 + w.len(), o));
        buf.push(ty);
        buf.push(r);
        buf.extend_from_slice(w);
        ins.push(m.push_words(&buf));
        r
    };
    let cast = |m: &mut SpvModule, ins: &mut Vec<InsSpan>, v: u32, frm: u32, to: u32| -> u32 {
        if frm == to {
            v
        } else {
            emit_val(m, ins, OP_BITCAST, to, &[v])
        }
    };
    let word = |m: &mut SpvModule, ins: &mut Vec<InsSpan>, idx_i: u32, w: u32| -> u32 {
        let mul = emit_val(m, ins, OP_IMUL, ity, &[idx_i, ic[&8]]);
        let add = emit_val(m, ins, OP_IADD, ity, &[mul, ic[&w]]);
        let p = emit_val(m, ins, OP_ACCESS_CHAIN, tptr, &[table, ic[&0], add]);
        let ld = emit_val(m, ins, OP_LOAD, tword_ty, &[p]);
        cast(m, ins, ld, tword_ty, u32_ty)
    };
    let lt = |m: &mut SpvModule,
              ins: &mut Vec<InsSpan>,
              ahi: u32,
              alo: u32,
              bhi: u32,
              blo: u32,
              eq: bool|
     -> u32 {
        let c1 = emit_val(m, ins, OP_ULESS_THAN, bty, &[ahi, bhi]);
        let c2 = emit_val(m, ins, OP_IEQUAL, bty, &[ahi, bhi]);
        let c3 = emit_val(
            m,
            ins,
            if eq {
                OP_ULESS_THAN_EQUAL
            } else {
                OP_ULESS_THAN
            },
            bty,
            &[alo, blo],
        );
        let c4 = emit_val(m, ins, OP_LOGICAL_AND, bty, &[c2, c3]);
        emit_val(m, ins, OP_LOGICAL_OR, bty, &[c1, c4])
    };
    let add64 = |m: &mut SpvModule,
                 ins: &mut Vec<InsSpan>,
                 alo: u32,
                 ahi: u32,
                 blo: u32,
                 bhi: u32|
     -> (u32, u32) {
        let lo = emit_val(m, ins, OP_IADD, u32_ty, &[alo, blo]);
        let hi_sum = emit_val(m, ins, OP_IADD, u32_ty, &[ahi, bhi]);
        let carry_cmp = emit_val(m, ins, OP_ULESS_THAN, bty, &[lo, alo]);
        let carry = emit_val(m, ins, OP_SELECT, u32_ty, &[carry_cmp, u[&1], u[&0]]);
        let hi = emit_val(m, ins, OP_IADD, u32_ty, &[hi_sum, carry]);
        (lo, hi)
    };
    let access = |m: &mut SpvModule, ins: &mut Vec<InsSpan>, alo: u32, ahi: u32| -> u32 {
        let cc = emit_val(m, ins, OP_COMPOSITE_CONSTRUCT, v2, &[alo, ahi]);
        let bc = emit_val(m, ins, OP_BITCAST, u64_ty, &[cc]);
        let mut p = emit_val(m, ins, OP_CONVERT_U_TO_PTR, h.pptr, &[bc]);
        if let Some((mp, mi)) = h.member {
            p = emit_val(m, ins, OP_ACCESS_CHAIN, mp, &[p, mi]);
        }
        let mut ops = Vec::with_capacity(1 + h.mem.len());
        ops.push(p);
        ops.extend_from_slice(&h.mem);
        let ld = emit_val(m, ins, OP_LOAD, h.word, &ops);
        cast(m, ins, ld, h.word, u32_ty)
    };

    let fid = m.new_id();
    let plo = m.new_id();
    let phi = m.new_id();
    let fty = m.add_type(OP_TYPE_FUNCTION, &[v4, h.lo, h.hi]);
    let lbl_e = m.new_id();
    let lbl_hot = m.new_id();
    let lbl_cold = m.new_id();
    let lbl_m = m.new_id();

    ins.push(m.push_words(&[op_word(5, OP_FUNCTION), v4, fid, 0, fty]));
    ins.push(m.push_words(&[op_word(3, OP_FUNCTION_PARAMETER), h.lo, plo]));
    ins.push(m.push_words(&[op_word(3, OP_FUNCTION_PARAMETER), h.hi, phi]));
    emit_op(m, &mut ins, OP_LABEL, &[lbl_e]);

    let lu = cast(m, &mut ins, plo, h.lo, u32_ty);
    let hu = cast(m, &mut ins, phi, h.hi, u32_ty);
    let mut al = vec![lu];
    let mut ah = vec![hu];
    for k in 1..n {
        let (x, y) = add64(m, &mut ins, lu, hu, u[&((4 * k) as u32)], u[&0]);
        al.push(x);
        ah.push(y);
    }
    let c: [u32; 6] = [
        emit_val(m, &mut ins, OP_LOAD, u32_ty, &[cache[0]]),
        emit_val(m, &mut ins, OP_LOAD, u32_ty, &[cache[1]]),
        emit_val(m, &mut ins, OP_LOAD, u32_ty, &[cache[2]]),
        emit_val(m, &mut ins, OP_LOAD, u32_ty, &[cache[3]]),
        emit_val(m, &mut ins, OP_LOAD, u32_ty, &[cache[4]]),
        emit_val(m, &mut ins, OP_LOAD, u32_ty, &[cache[5]]),
    ];
    let hit1 = lt(m, &mut ins, c[1], c[0], hu, lu, true);
    let hit2 = lt(m, &mut ins, ah[n - 1], al[n - 1], c[3], c[2], false);
    let hit = emit_val(m, &mut ins, OP_LOGICAL_AND, bty, &[hit1, hit2]);
    emit_op(m, &mut ins, OP_SELECTION_MERGE, &[lbl_m, 0]);
    emit_op(
        m,
        &mut ins,
        OP_BRANCH_CONDITIONAL,
        &[hit, lbl_hot, lbl_cold],
    );

    // HOT block
    emit_op(m, &mut ins, OP_LABEL, &[lbl_hot]);
    let mut hv = Vec::with_capacity(4);
    for k in 0..n {
        let (pl, ph) = add64(m, &mut ins, al[k], ah[k], c[4], c[5]);
        hv.push(access(m, &mut ins, pl, ph));
    }
    for _ in n..4 {
        hv.push(u[&0]);
    }
    let hr = emit_val(m, &mut ins, OP_COMPOSITE_CONSTRUCT, v4, &hv);
    emit_op(m, &mut ins, OP_BRANCH, &[lbl_m]);

    // COLD block: allocate labels and loop phis in exact Python order.
    let lh = m.new_id();
    let lb = m.new_id();
    let lc = m.new_id();
    let lm = m.new_id();
    let sb = m.new_id();
    let sh = m.new_id();
    let sbb = m.new_id();
    let sc_lbl = m.new_id();
    let sm = m.new_id();
    let smm = m.new_id();
    let k0 = m.new_id();
    let acc = m.new_id();
    let k1 = m.new_id();
    let acc2 = m.new_id();
    let x0 = m.new_id();
    let s0 = m.new_id();
    let x1 = m.new_id();
    let s1 = m.new_id();

    emit_op(m, &mut ins, OP_LABEL, &[lbl_cold]);
    emit_op(m, &mut ins, OP_BRANCH, &[lh]);
    emit_op(m, &mut ins, OP_LABEL, &[lh]);
    ins.push(m.push_words(&[op_word(7, OP_PHI), u32_ty, k0, u[&0], lbl_cold, k1, lc]));
    ins.push(m.push_words(&[op_word(7, OP_PHI), v4, acc, z4, lbl_cold, acc2, lc]));
    emit_op(m, &mut ins, OP_LOOP_MERGE, &[lm, lc, LOOP_DONT_UNROLL]);
    emit_op(m, &mut ins, OP_BRANCH, &[lb]);
    emit_op(m, &mut ins, OP_LABEL, &[lb]);

    let k4 = emit_val(m, &mut ins, OP_IMUL, u32_ty, &[k0, u[&4]]);
    let (x, y) = add64(m, &mut ins, lu, hu, k4, u[&0]);
    let shl_y = emit_val(m, &mut ins, OP_SHL_LOGICAL, u32_ty, &[y, u[&11]]);
    let shr_x = emit_val(m, &mut ins, OP_SHR_LOGICAL, u32_ty, &[x, u[&21]]);
    let chunk = emit_val(m, &mut ins, OP_BITWISE_OR, u32_ty, &[shl_y, shr_x]);
    let ch_mask = emit_val(m, &mut ins, OP_BITWISE_AND, u32_ty, &[chunk, u[&8191]]);
    let ch_i = cast(m, &mut ins, ch_mask, u32_ty, ity);
    let hw = word(m, &mut ins, ch_i, 6);
    let hidx = emit_val(m, &mut ins, OP_BITWISE_AND, u32_ty, &[hw, u[&8191]]);

    let hne0 = emit_val(m, &mut ins, OP_INOT_EQUAL, bty, &[hidx, u[&0]]);
    let hshr = emit_val(m, &mut ins, OP_SHR_LOGICAL, u32_ty, &[hw, u[&13]]);
    let heq = emit_val(m, &mut ins, OP_IEQUAL, bty, &[hshr, chunk]);
    let hand1 = emit_val(m, &mut ins, OP_LOGICAL_AND, bty, &[hne0, heq]);
    let ylt = emit_val(m, &mut ins, OP_ULESS_THAN, bty, &[y, u[&256]]);
    let hok1 = emit_val(m, &mut ins, OP_LOGICAL_AND, bty, &[hand1, ylt]);
    let hidx_i = cast(m, &mut ins, hidx, u32_ty, ity);
    let hw3 = word(m, &mut ins, hidx_i, 3);
    let hw2 = word(m, &mut ins, hidx_i, 2);
    let hlt = lt(m, &mut ins, y, x, hw3, hw2, false);
    let hok = emit_val(m, &mut ins, OP_LOGICAL_AND, bty, &[hok1, hlt]);
    emit_op(m, &mut ins, OP_SELECTION_MERGE, &[smm, 0]);
    emit_op(m, &mut ins, OP_BRANCH_CONDITIONAL, &[hok, smm, sb]);

    emit_op(m, &mut ins, OP_LABEL, &[sb]);
    emit_op(m, &mut ins, OP_BRANCH, &[sh]);
    emit_op(m, &mut ins, OP_LABEL, &[sh]);
    ins.push(m.push_words(&[op_word(7, OP_PHI), ity, x0, ic[&0], sb, x1, sc_lbl]));
    ins.push(m.push_words(&[op_word(7, OP_PHI), ity, s0, ic[&4096], sb, s1, sc_lbl]));
    emit_op(m, &mut ins, OP_LOOP_MERGE, &[sm, sc_lbl, LOOP_DONT_UNROLL]);
    emit_op(m, &mut ins, OP_BRANCH, &[sbb]);
    emit_op(m, &mut ins, OP_LABEL, &[sbb]);

    let nx = emit_val(m, &mut ins, OP_IADD, ity, &[x0, s0]);
    let nw1 = word(m, &mut ins, nx, 1);
    let nw0 = word(m, &mut ins, nx, 0);
    let nle = lt(m, &mut ins, nw1, nw0, y, x, true);
    ins.push(m.push_words(&[op_word(6, OP_SELECT), ity, x1, nle, nx, x0]));
    ins.push(m.push_words(&[op_word(5, OP_SHR_LOGICAL), ity, s1, s0, ic[&1]]));
    let more = emit_val(m, &mut ins, OP_INOT_EQUAL, bty, &[s1, ic[&0]]);
    emit_op(m, &mut ins, OP_BRANCH, &[sc_lbl]);
    emit_op(m, &mut ins, OP_LABEL, &[sc_lbl]);
    emit_op(m, &mut ins, OP_BRANCH_CONDITIONAL, &[more, sh, sm]);
    emit_op(m, &mut ins, OP_LABEL, &[sm]);
    emit_op(m, &mut ins, OP_BRANCH, &[smm]);
    emit_op(m, &mut ins, OP_LABEL, &[smm]);

    let idx = emit_val(m, &mut ins, OP_PHI, ity, &[hidx_i, lb, x1, sm]);
    let mut ws = [0u32; 6];
    for w in 0..6u32 {
        ws[w as usize] = word(m, &mut ins, idx, w);
    }
    let f1 = lt(m, &mut ins, ws[1], ws[0], y, x, true);
    let f2 = lt(m, &mut ins, y, x, ws[3], ws[2], false);
    let found = emit_val(m, &mut ins, OP_LOGICAL_AND, bty, &[f1, f2]);
    for i in 0..6 {
        let cur_v = emit_val(m, &mut ins, OP_LOAD, u32_ty, &[cache[i]]);
        let sel_v = emit_val(m, &mut ins, OP_SELECT, u32_ty, &[found, ws[i], cur_v]);
        emit_op(m, &mut ins, OP_STORE, &[cache[i], sel_v]);
    }
    let (pl, ph) = add64(m, &mut ins, x, y, ws[4], ws[5]);
    let sink0 = word(m, &mut ins, ic[&0], 6);
    let sink1 = word(m, &mut ins, ic[&0], 7);
    let al_s = emit_val(m, &mut ins, OP_SELECT, u32_ty, &[found, pl, sink0]);
    let ah_s = emit_val(m, &mut ins, OP_SELECT, u32_ty, &[found, ph, sink1]);
    let got = access(m, &mut ins, al_s, ah_s);
    let got_s = emit_val(m, &mut ins, OP_SELECT, u32_ty, &[found, got, u[&0]]);
    ins.push(m.push_words(&[
        op_word(6, OP_VECTOR_INSERT_DYNAMIC),
        v4,
        acc2,
        acc,
        got_s,
        k0,
    ]));
    ins.push(m.push_words(&[op_word(5, OP_IADD), u32_ty, k1, k0, u[&1]]));
    let c_n = m.add_const(u32_ty, n as u32);
    let more2 = emit_val(m, &mut ins, OP_ULESS_THAN, bty, &[k1, c_n]);
    emit_op(m, &mut ins, OP_BRANCH, &[lc]);
    emit_op(m, &mut ins, OP_LABEL, &[lc]);
    emit_op(m, &mut ins, OP_BRANCH_CONDITIONAL, &[more2, lh, lm]);
    emit_op(m, &mut ins, OP_LABEL, &[lm]);
    emit_op(m, &mut ins, OP_BRANCH, &[lbl_m]);
    emit_op(m, &mut ins, OP_LABEL, &[lbl_m]);
    let ret_phi = emit_val(m, &mut ins, OP_PHI, v4, &[hr, lbl_hot, acc2, lm]);
    emit_op(m, &mut ins, OP_RETURN_VALUE, &[ret_phi]);
    emit_op(m, &mut ins, OP_FUNCTION_END, &[]);

    m.ins.extend(ins);
    Ok(fid)
}

/// Replace runs of calls to GlobalToStorage raw load helpers with per-table cached loaders.
pub fn cache_raw_loads(m: &mut SpvModule, tables: &HashSet<u32>) -> SpvResult<usize> {
    if tables.is_empty() {
        return Ok(0);
    }
    if let Some(needs) = m.needs {
        if (needs & SPV_NEED_CACHE_RAW_LOAD) == 0 {
            return Ok(0);
        }
    }
    let ent = m.entry_function()?;
    let fns: Vec<u32> = m
        .ins
        .iter()
        .filter_map(|&sp| {
            let x = m.span_words(sp);
            ((x[0] & 0xffff) == OP_FUNCTION && x.len() >= 3).then(|| x[2])
        })
        .collect();

    let mut helpers: OrderedMap<u32, RawLoadHelper> = OrderedMap::new();
    for &f in &fns {
        if f == ent {
            continue;
        }
        if let Some(h) = raw_load_helper(m, f, tables)? {
            helpers.insert(f, h);
        }
    }
    if helpers.is_empty() {
        return Ok(0);
    }

    // Collect consecutive runs of up to GMEM_RUN_WORDS calls to the same helper.
    let mut runs: Vec<(u32, Vec<RunCall>)> = Vec::new();
    for &f in &fns {
        if helpers.contains_key(&f) {
            continue;
        }
        let (a, e) = m.function_range(f)?;
        let body = &m.ins[a..=e];
        let mut defs: FxHashMap<u32, InsSpan> = FxHashMap::default();
        for &sp in body {
            let x = m.span_words(sp);
            let op = x[0] & 0xffff;
            if x.len() > 2 && !is_no_result_op(op) && op != OP_LABEL {
                defs.insert(x[2], sp);
            }
        }
        let root = |mut v: u32| -> u32 {
            while let Some(&sp) = defs.get(&v) {
                let x = m.span_words(sp);
                if matches!(x[0] & 0xffff, OP_BITCAST | OP_COPY_OBJECT) && x.len() >= 4 {
                    v = x[3];
                } else {
                    break;
                }
            }
            v
        };
        let cval = |v: u32| -> Option<u32> {
            let r = root(v);
            m.consts
                .get(&r)
                .and_then(|(_, vals)| (vals.len() == 1).then(|| vals[0]))
        };
        let addr = |lo: u32, hi: u32| -> Option<AddrKey> {
            let rlo = root(lo);
            if let Some(&xsp) = defs.get(&rlo) {
                let x = m.span_words(xsp);
                if (x[0] & 0xffff) == OP_IADD && x.len() >= 5 {
                    let c3 = cval(x[3]);
                    let c4 = cval(x[4]);
                    if c3.is_some() != c4.is_some() {
                        let (b, c) = if let Some(cv) = c3 {
                            (root(x[4]), cv)
                        } else {
                            (root(x[3]), c4.unwrap_or(0))
                        };
                        let rhi = root(hi);
                        let Some(&ysp) = defs.get(&rhi) else {
                            return (c == 0).then_some((b, rhi, c));
                        };
                        let y = m.span_words(ysp);
                        if (y[0] & 0xffff) != OP_IADD || y.len() < 5 {
                            return (c == 0).then_some((b, rhi, c));
                        }
                        for (h_op, s_op) in [(y[3], y[4]), (y[4], y[3])] {
                            let Some(&ssp) = defs.get(&root(s_op)) else {
                                continue;
                            };
                            let s = m.span_words(ssp);
                            if (s[0] & 0xffff) != OP_SELECT
                                || s.len() < 6
                                || cval(s[4]) != Some(1)
                                || cval(s[5]) != Some(0)
                            {
                                continue;
                            }
                            let Some(&ltsp) = defs.get(&root(s[3])) else {
                                continue;
                            };
                            let lt = m.span_words(ltsp);
                            if (lt[0] & 0xffff) == OP_ULESS_THAN
                                && lt.len() >= 5
                                && root(lt[3]) == rlo
                                && root(lt[4]) == b
                            {
                                return Some((b, root(h_op), c));
                            }
                        }
                        return None;
                    }
                }
            }
            Some((rlo, root(hi), 0))
        };

        let mut cur: Vec<RunCall> = Vec::new();
        for (k, &sp) in body.iter().enumerate() {
            let x = m.span_words(sp);
            let op = x[0] & 0xffff;
            if op == OP_FUNCTION_CALL && x.len() == 6 && helpers.contains_key(&x[3]) {
                let ad = addr(x[4], x[5]);
                let can_extend =
                    if let (Some(ad_val), Some(&(_, last_sp, Some(last_ad)))) = (ad, cur.last()) {
                        let last_callee = m.span_words(last_sp)[3];
                        x[3] == last_callee
                            && ad_val.0 == last_ad.0
                            && ad_val.1 == last_ad.1
                            && ad_val.2 == last_ad.2.wrapping_add(4)
                            && cur.len() < GMEM_RUN_WORDS
                    } else {
                        false
                    };
                if can_extend {
                    cur.push((k, sp, ad));
                    continue;
                }
                if !cur.is_empty() {
                    runs.push((f, std::mem::take(&mut cur)));
                }
                cur.push((k, sp, ad));
                continue;
            }
            if (op == OP_LABEL
                || is_run_breaker(op)
                || op == OP_FUNCTION_CALL
                || (op == OP_STORE
                    && !matches!(store_class(m, &defs, x[1]), Some(SC_FUNCTION | SC_PRIVATE))))
                && !cur.is_empty()
            {
                runs.push((f, std::mem::take(&mut cur)));
            }
        }
        if !cur.is_empty() {
            runs.push((f, cur));
        }
    }

    let total_calls: usize = runs.iter().map(|(_, c)| c.len()).sum();
    if total_calls < GMEM_CACHE_MIN_CALLS {
        return Ok(0);
    }

    // Declarations in exact Python order.
    let bty = m.add_type(OP_TYPE_BOOL, &[]);
    let u32_ty = m.add_type(OP_TYPE_INT, &[32, 0]);
    let v2 = m.add_type(OP_TYPE_VECTOR, &[u32_ty, 2]);
    let v4 = m.add_type(OP_TYPE_VECTOR, &[u32_ty, 4]);
    let u64_ty = m.add_type(OP_TYPE_INT, &[64, 0]);
    let ppriv = m.add_type(OP_TYPE_POINTER, &[SC_PRIVATE, u32_ty]);

    let mut u_consts = FxHashMap::default();
    for v in [0u32, 1, 4, 11, 13, 21, 256, 8191, 0xffff_ffff] {
        u_consts.insert(v, m.add_const(u32_ty, v));
    }
    for k in 1..GMEM_RUN_WORDS {
        let v = (4 * k) as u32;
        u_consts.insert(v, m.add_const(u32_ty, v));
    }
    let z4 = m.new_id();
    m.insert_decl(&[op_word(3, OP_CONSTANT_NULL), v4, z4]);

    let mut caches: FxHashMap<u32, [u32; 6]> = FxHashMap::default();
    let mut new_globals: Vec<u32> = Vec::new();
    for h in helpers.values() {
        if caches.contains_key(&h.table) {
            continue;
        }
        let mut cv = [0u32; 6];
        for (k, slot) in cv.iter_mut().enumerate() {
            let id = m.new_id();
            let init = if k < 2 {
                u_consts[&0xffff_ffff]
            } else {
                u_consts[&0]
            };
            m.insert_decl(&[op_word(5, OP_VARIABLE), ppriv, id, SC_PRIVATE, init]);
            *slot = id;
            new_globals.push(id);
        }
        caches.insert(h.table, cv);
    }
    if m.header[1] >= 0x10400 {
        m.append_entry_interface(&new_globals)?;
    }

    let types = CachedLoadTypes {
        bool_ty: bty,
        u32_ty,
        v2,
        v4,
        u64_ty,
        z4,
        u_consts,
    };

    let mut gfns: FxHashMap<(u32, usize), u32> = FxHashMap::default();
    for (&f, h) in helpers.iter() {
        let mut run_lens: BTreeSet<usize> = BTreeSet::new();
        for (_, c) in &runs {
            let callee = m.span_words(c[0].1)[3];
            if callee == f {
                run_lens.insert(c.len());
            }
        }
        let cache = caches[&h.table];
        for n in run_lens {
            let gf = cached_load_fn(m, h, n, &cache, &types)?;
            gfns.insert((f, n), gf);
        }
    }

    // Rewrite call sites.
    let mut done = 0usize;
    for &f in &fns {
        if helpers.contains_key(&f) {
            continue;
        }
        let mine: Vec<&Vec<RunCall>> = runs
            .iter()
            .filter_map(|(g, c)| (*g == f).then_some(c))
            .collect();
        if mine.is_empty() {
            continue;
        }
        let (a, e) = m.function_range(f)?;
        let body = m.ins[a..=e].to_vec();
        let mut rep: FxHashMap<usize, Vec<InsSpan>> = FxHashMap::default();
        for c in mine {
            let (k0, sp0, _) = c[0];
            let n = c.len();
            let (callee, arg_lo, arg_hi) = {
                let x0 = m.span_words(sp0);
                (x0[3], x0[4], x0[5])
            };
            let r = m.new_id();
            let mut new_ins = Vec::with_capacity(1 + 2 * n);
            new_ins.push(m.push_words(&[
                op_word(6, OP_FUNCTION_CALL),
                v4,
                r,
                gfns[&(callee, n)],
                arg_lo,
                arg_hi,
            ]));
            for (j, &(_, sp, _)) in c.iter().enumerate() {
                let (x1, x2) = {
                    let x = m.span_words(sp);
                    (x[1], x[2])
                };
                let w = m.new_id();
                new_ins.push(m.push_words(&[
                    op_word(5, OP_COMPOSITE_EXTRACT),
                    u32_ty,
                    w,
                    r,
                    j as u32,
                ]));
                let conv_op = if x1 == u32_ty {
                    OP_COPY_OBJECT
                } else {
                    OP_BITCAST
                };
                new_ins.push(m.push_words(&[op_word(4, conv_op), x1, x2, w]));
            }
            rep.insert(k0, new_ins);
            for &(k, _, _) in &c[1..] {
                rep.insert(k, Vec::new());
            }
            done += n;
        }
        let mut out = Vec::with_capacity(body.len());
        for (k, sp) in body.into_iter().enumerate() {
            if let Some(repl) = rep.remove(&k) {
                out.extend(repl);
            } else {
                out.push(sp);
            }
        }
        m.ins.splice(a..=e, out);
    }

    // Remove helpers with no remaining callers.
    let called: FxHashSet<u32> = m
        .ins
        .iter()
        .filter_map(|&sp| {
            let x = m.span_words(sp);
            ((x[0] & 0xffff) == OP_FUNCTION_CALL && x.len() >= 4).then(|| x[3])
        })
        .collect();
    let helper_ids: Vec<u32> = helpers.keys().copied().collect();
    for f in helper_ids {
        if called.contains(&f) {
            continue;
        }
        let (a, e) = m.function_range(f)?;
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
            !(matches!(x[0] & 0xffff, OP_NAME | OP_DECORATE)
                && x.len() >= 2
                && gone.contains(&x[1]))
        });
    }

    m.reindex();
    Ok(done)
}
