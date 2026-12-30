//! Local variable promotion, GlobalToStorage helper simplification, render-scale identity
//! folding, and pool search loop folding.

use crate::consts::*;
use crate::error::SpvResult;
use crate::ir::{op_word, spv_str_eq, FxHashMap, FxHashSet, InsSpan, SpvModule};
use crate::passes::remap_operands_map;
use crate::passes::textures::lower_image_offsets;
use crate::prepass::{promote_locals_flat, PromoteFlatOutcome};
use crate::scratch::{CfgEdge, SpvScratch};

/// Rewrite a GlobalToStorage raw helper's address and write log so it can lose its `inPool`
/// branch and safely sink out-of-pool accesses to entry 0 words 6..7.
pub fn gmem_sink(m: &mut SpvModule, body: &mut Vec<InsSpan>, cond: u32) -> SpvResult<bool> {
    let cu: Vec<InsSpan> = body
        .iter()
        .copied()
        .filter(|&sp| (m.words[sp.off as usize] & 0xffff) == OP_CONVERT_U_TO_PTR)
        .collect();
    let ac = body.iter().copied().find(|&sp| {
        let x = m.span_words(sp);
        (x[0] & 0xffff) == OP_ACCESS_CHAIN && x.len() == 6
    });
    let (Some(ac_sp), true) = (ac, cu.len() == 1) else {
        return Ok(false);
    };
    let (ac1, ac3, ac4) = {
        let x = m.span_words(ac_sp);
        (x[1], x[3], x[4])
    };
    if !m.consts.contains_key(&ac4) {
        return Ok(false);
    }

    let mut defs: FxHashMap<u32, InsSpan> = FxHashMap::default();
    for &sp in body.iter() {
        let x = m.span_words(sp);
        if x.len() > 2 && !is_no_result_op(x[0] & 0xffff) {
            defs.insert(x[2], sp);
        }
    }
    let cu_src = m.span_words(cu[0])[3];
    let bc_sp = match defs.get(&cu_src).copied() {
        Some(sp) if (m.words[sp.off as usize] & 0xffff) == OP_BITCAST => sp,
        _ => return Ok(false),
    };
    let bc_src = m.span_words(bc_sp)[3];
    let cc_sp = match defs.get(&bc_src).copied() {
        Some(sp) => {
            let x = m.span_words(sp);
            if (x[0] & 0xffff) == OP_COMPOSITE_CONSTRUCT && x.len() == 5 {
                sp
            } else {
                return Ok(false);
            }
        }
        None => return Ok(false),
    };

    let cc_ty = m.span_words(cc_sp)[1];
    let u32_ty = m
        .type_words(cc_ty)
        .and_then(|tw| tw.get(2).copied())
        .unwrap_or(0);
    let ac_pt = m.pointee(ac1)?;
    if ac_pt != (SC_UNIFORM, u32_ty) && ac_pt != (SC_STORAGE_BUFFER, u32_ty) {
        return Ok(false);
    }
    let ity = m.consts.get(&ac4).map(|(t, _)| *t).unwrap_or(0);

    let mut ins = Vec::with_capacity(6);
    for (k, w) in [
        (3usize, GMEM_MAP_SINK_WORDS[0]),
        (4usize, GMEM_MAP_SINK_WORDS[1]),
    ] {
        let p_ = m.new_id();
        let v_ = m.new_id();
        let s_ = m.new_id();
        let cw = m.add_const(ity, w);
        let cc_k = m.span_words(cc_sp)[k];
        ins.push(m.push_words(&[op_word(6, OP_ACCESS_CHAIN), ac1, p_, ac3, ac4, cw]));
        ins.push(m.push_words(&[op_word(4, OP_LOAD), u32_ty, v_, p_]));
        ins.push(m.push_words(&[op_word(6, OP_SELECT), u32_ty, s_, cond, cc_k, v_]));
        m.span_words_mut(cc_sp)[k] = s_;
    }

    if let Some(at) = body.iter().position(|&sp| sp == cc_sp) {
        body.splice(at..at, ins);
    }

    let never = m.add_const(u32_ty, 0xffff_ffff);
    let nothing = m.add_const(u32_ty, 0);

    let is_log_word = |m: &SpvModule, sp: InsSpan| -> bool {
        let x = m.span_words(sp);
        if x.len() < 4 {
            return false;
        }
        let Some(&ch_sp) = defs.get(&x[3]) else {
            return false;
        };
        let ch = m.span_words(ch_sp);
        (ch[0] & 0xffff) == OP_ACCESS_CHAIN
            && m.pointee(ch[1])
                .is_ok_and(|(sc, _)| sc == SC_STORAGE_BUFFER)
    };

    let snapshot = body.clone();
    for sp in snapshot {
        let op = m.words[sp.off as usize] & 0xffff;
        if op == OP_ATOMIC_COMPARE_EXCHANGE && is_log_word(m, sp) {
            let x8 = m.span_words(sp)[8];
            let s_ = m.new_id();
            let sel = m.push_words(&[op_word(6, OP_SELECT), u32_ty, s_, cond, x8, never]);
            if let Some(pos) = body.iter().position(|&b| b == sp) {
                body.insert(pos, sel);
            }
            m.span_words_mut(sp)[8] = s_;
        } else if op == OP_ATOMIC_OR && is_log_word(m, sp) {
            let x6 = m.span_words(sp)[6];
            let s_ = m.new_id();
            let sel = m.push_words(&[op_word(6, OP_SELECT), u32_ty, s_, cond, x6, nothing]);
            if let Some(pos) = body.iter().position(|&b| b == sp) {
                body.insert(pos, sel);
            }
            m.span_words_mut(sp)[6] = s_;
        }
    }

    Ok(true)
}

/// Collapse 8-probe CAS logs and branchless `inPool` in GlobalToStorage raw helpers, and pass
/// read-only `Function` pointer parameters of non-entry functions by value.
pub fn simplify_helpers(m: &mut SpvModule) -> SpvResult<bool> {
    if let Some(needs) = m.needs {
        if (needs & SPV_NEED_SIMPLIFY_HELPER) == 0 {
            return Ok(false);
        }
    }
    let ent = m.entry_function()?;
    let non_entry_fns: Vec<u32> = m
        .ins
        .iter()
        .filter_map(|&sp| {
            let x = m.span_words(sp);
            ((x[0] & 0xffff) == OP_FUNCTION && x.len() >= 3 && x[2] != ent).then(|| x[2])
        })
        .collect();

    let mut ro_fns: FxHashMap<u32, Vec<(usize, u32, u32)>> = FxHashMap::default();
    let mut changed = false;

    for f in non_entry_fns {
        let (mut a, mut e) = m.function_range(f)?;
        let mut body: Vec<InsSpan> = m.ins[a..=e].to_vec();
        let raw = body
            .iter()
            .any(|&sp| (m.words[sp.off as usize] & 0xffff) == OP_CONVERT_U_TO_PTR);
        let cas: Vec<usize> = body
            .iter()
            .enumerate()
            .filter_map(|(i, &sp)| {
                ((m.words[sp.off as usize] & 0xffff) == OP_ATOMIC_COMPARE_EXCHANGE).then_some(i)
            })
            .collect();

        // 1. Collapse 8-probe CAS chain to 1 probe.
        if raw && cas.len() == 8 {
            let k0 = cas[0];
            let hi = (k0 + 12).min(body.len());
            let ksel = (k0 + 1..hi)
                .find(|&i| (m.words[body[i].off as usize] & 0xffff) == OP_SELECTION_MERGE);
            if let Some(ksel) = ksel {
                let mlbl = m.span_words(body[ksel])[1];
                let km = (ksel + 2..body.len()).find(|&i| {
                    let x = m.span_words(body[i]);
                    (x[0] & 0xffff) == OP_LABEL && x.len() >= 2 && x[1] == mlbl
                });
                if let Some(km) = km {
                    let mut gone = FxHashSet::default();
                    for &sp in &body[k0 + 1..=km] {
                        let x = m.span_words(sp);
                        let op = x[0] & 0xffff;
                        if op == OP_LABEL && x.len() >= 2 {
                            gone.insert(x[1]);
                        } else if x.len() > 2 && !is_no_result_op(op) {
                            gone.insert(x[2]);
                        }
                    }
                    body.drain(k0 + 1..=km);
                    m.ins.splice(a..=e, body);
                    m.retain_ins(|x| {
                        !(matches!(x[0] & 0xffff, OP_NAME | OP_DECORATE)
                            && x.len() >= 2
                            && gone.contains(&x[1]))
                    });
                    (a, e) = m.function_range(f)?;
                    body = m.ins[a..=e].to_vec();
                    changed = true;
                }
            }
        }

        // 2. Eliminate inPool branch guarding the physical pointer access.
        let ksel = if raw {
            body.iter()
                .position(|&sp| (m.words[sp.off as usize] & 0xffff) == OP_SELECTION_MERGE)
        } else {
            None
        };
        if let Some(ksel) = ksel {
            if ksel + 2 < body.len()
                && (m.words[body[ksel + 1].off as usize] & 0xffff) == OP_BRANCH_CONDITIONAL
            {
                let merge_lbl = m.span_words(body[ksel])[1];
                let kbr = ksel + 1;
                let (cond, true_lbl) = {
                    let x = m.span_words(body[kbr]);
                    (x[1], x[2])
                };
                let km_lbl = (ksel + 2..body.len()).find(|&i| {
                    let x = m.span_words(body[i]);
                    (x[0] & 0xffff) == OP_LABEL && x.len() >= 2 && x[1] == merge_lbl
                });
                let around = km_lbl.is_some_and(|km| {
                    (kbr..km)
                        .any(|i| (m.words[body[i].off as usize] & 0xffff) == OP_CONVERT_U_TO_PTR)
                });
                if around {
                    if let Some(km) = km_lbl {
                        let after_ok = km + 1 < body.len()
                            && matches!(
                                m.words[body[km + 1].off as usize] & 0xffff,
                                OP_RETURN | OP_RETURN_VALUE
                            );
                        if after_ok && gmem_sink(m, &mut body, cond)? {
                            let km_lbl = (ksel + 2..body.len())
                                .find(|&i| {
                                    let x = m.span_words(body[i]);
                                    (x[0] & 0xffff) == OP_LABEL && x.len() >= 2 && x[1] == merge_lbl
                                })
                                .unwrap_or(km);
                            (a, e) = m.function_range(f)?;
                            let ret_true_sp = body[km_lbl - 1];
                            let ret_false_sp = body[km_lbl + 1];
                            let op_rt = m.words[ret_true_sp.off as usize] & 0xffff;
                            let op_rf = m.words[ret_false_sp.off as usize] & 0xffff;
                            if op_rt == OP_RETURN_VALUE && op_rf == OP_RETURN_VALUE {
                                let rt_val = m.span_words(ret_true_sp)[1];
                                let rf_val = m.span_words(ret_false_sp)[1];
                                let t_ins = body.iter().copied().find(|&sp| {
                                    let x = m.span_words(sp);
                                    x.len() > 2 && x[2] == rt_val
                                });
                                if let Some(ti) = t_ins {
                                    let ret_ty = m.span_words(ti)[1];
                                    let res_id = m.new_id();
                                    let sel_ins = m.push_words(&[
                                        op_word(6, OP_SELECT),
                                        ret_ty,
                                        res_id,
                                        cond,
                                        rt_val,
                                        rf_val,
                                    ]);
                                    m.span_words_mut(ret_true_sp)[1] = res_id;
                                    body.drain(km_lbl..km_lbl + 2);
                                    body.drain(ksel..ksel + 3);
                                    if let Some(ret_idx) =
                                        body.iter().position(|&sp| sp == ret_true_sp)
                                    {
                                        body.insert(ret_idx, sel_ins);
                                    }
                                    m.ins.splice(a..=e, body);
                                    let gone_lbls = [merge_lbl, true_lbl];
                                    m.retain_ins(|x| {
                                        !(matches!(x[0] & 0xffff, OP_NAME | OP_DECORATE)
                                            && x.len() >= 2
                                            && gone_lbls.contains(&x[1]))
                                    });
                                    (a, e) = m.function_range(f)?;
                                    body = m.ins[a..=e].to_vec();
                                    changed = true;
                                }
                            } else if op_rt == OP_RETURN && op_rf == OP_RETURN {
                                body.drain(km_lbl..km_lbl + 2);
                                body.drain(ksel..ksel + 3);
                                m.ins.splice(a..=e, body);
                                let gone_lbls = [merge_lbl, true_lbl];
                                m.retain_ins(|x| {
                                    !(matches!(x[0] & 0xffff, OP_NAME | OP_DECORATE)
                                        && x.len() >= 2
                                        && gone_lbls.contains(&x[1]))
                                });
                                (a, e) = m.function_range(f)?;
                                body = m.ins[a..=e].to_vec();
                                changed = true;
                            }
                        }
                    }
                }
            }
        }

        // 3. Pass read-only Function pointer parameters by value.
        let mut params: Vec<(usize, u32, u32)> = Vec::new();
        let mut k = 1usize;
        while k < body.len() && (m.words[body[k].off as usize] & 0xffff) == OP_FUNCTION_PARAMETER {
            let x = m.span_words(body[k]);
            params.push((k, x[1], x[2]));
            k += 1;
        }
        if params.is_empty() {
            continue;
        }
        let p_ids: FxHashSet<u32> = params.iter().map(|&(_, _, pid)| pid).collect();
        let mut bad = FxHashSet::default();
        for &sp in &body[k..] {
            let x = m.span_words(sp);
            let op = x[0] & 0xffff;
            if op == OP_LOAD && x.len() == 4 && p_ids.contains(&x[3]) {
                continue;
            }
            for &w in x.iter().skip(1) {
                if p_ids.contains(&w) {
                    bad.insert(w);
                }
            }
        }

        let mut ro: Vec<(usize, u32, u32)> = Vec::new();
        let mut new_ptys: Vec<u32> = Vec::with_capacity(params.len());
        for (idx, &(_, pty, pid)) in params.iter().enumerate() {
            if !bad.contains(&pid) && m.op(pty) == Some(OP_TYPE_POINTER) {
                let (sc, vty) = m.pointee(pty)?;
                if sc == SC_FUNCTION {
                    ro.push((idx, pid, vty));
                    m.span_words_mut(body[idx + 1])[1] = vty;
                    new_ptys.push(vty);
                    continue;
                }
            }
            new_ptys.push(pty);
        }
        if ro.is_empty() {
            continue;
        }

        let ro_pid: FxHashSet<u32> = ro.iter().map(|&(_, pid, _)| pid).collect();
        let mut remap: FxHashMap<u32, u32> = FxHashMap::default();
        let mut new_body = Vec::with_capacity(body.len());
        for sp in body {
            let x = m.span_words(sp);
            let op = x[0] & 0xffff;
            if op == OP_LOAD && x.len() == 4 && ro_pid.contains(&x[3]) {
                remap.insert(x[2], x[3]);
                continue;
            }
            if !remap.is_empty() {
                remap_operands_map(m.span_words_mut(sp), &remap);
            }
            new_body.push(sp);
        }

        let fn_ret_ty = m.span_words(new_body[0])[1];
        let mut ft_ops = Vec::with_capacity(1 + new_ptys.len());
        ft_ops.push(fn_ret_ty);
        ft_ops.extend_from_slice(&new_ptys);
        let new_ft = m.add_type(OP_TYPE_FUNCTION, &ft_ops);
        m.span_words_mut(new_body[0])[4] = new_ft;

        (a, e) = m.function_range(f)?;
        m.ins.splice(a..=e, new_body);
        ro_fns.insert(f, ro);
        changed = true;
    }

    if !ro_fns.is_empty() {
        let old_ins = std::mem::take(&mut m.ins);
        let mut out = Vec::with_capacity(old_ins.len() + 16);
        for sp in old_ins {
            let x = m.span_words(sp);
            if (x[0] & 0xffff) == OP_FUNCTION_CALL && x.len() >= 4 {
                if let Some(ro) = ro_fns.get(&x[3]) {
                    let mut call = x.to_vec();
                    for &(idx, _pid, vty) in ro {
                        let r = m.new_id();
                        let arg_ptr = call[4 + idx];
                        out.push(m.push_words(&[op_word(4, OP_LOAD), vty, r, arg_ptr]));
                        call[4 + idx] = r;
                    }
                    out.push(m.push_words(&call));
                    continue;
                }
            }
            out.push(sp);
        }
        m.ins = out;
    }

    if changed {
        m.reindex();
    }
    Ok(changed)
}

/// Replace calls to render-scale identity helpers (`TexelFetchScale` / `TextureSizeUnscale`)
/// with `OpCopyObject` of their first argument and remove unreferenced helpers.
pub fn scale_identity(m: &mut SpvModule) -> SpvResult<usize> {
    if let Some(needs) = m.needs {
        if (needs & SPV_NEED_SCALE_IDENTITY) == 0 {
            return Ok(0);
        }
    }
    let sup: FxHashSet<u32> = m
        .vars
        .iter()
        .filter_map(|(&v, &(_, sc))| {
            (sc == SC_UNIFORM && m.names.get(&v).map(String::as_str) == Some("support_buffer"))
                .then_some(v)
        })
        .collect();
    if sup.is_empty() {
        return Ok(0);
    }

    let glsl: FxHashSet<u32> = m
        .ins
        .iter()
        .filter_map(|&sp| {
            let x = m.span_words(sp);
            ((x[0] & 0xffff) == OP_EXT_INST_IMPORT
                && x.len() >= 3
                && spv_str_eq(&x[2..], "GLSL.std.450"))
            .then(|| x[1])
        })
        .collect();
    let ones: FxHashSet<u32> = m
        .consts
        .iter()
        .filter_map(|(&c, (t, v))| {
            (m.op(*t) == Some(OP_TYPE_FLOAT) && v.as_slice() == [0x3f80_0000]).then_some(c)
        })
        .collect();

    let ent = m.entry_function()?;
    let fns: Vec<(u32, u32)> = m
        .ins
        .iter()
        .filter_map(|&sp| {
            let x = m.span_words(sp);
            ((x[0] & 0xffff) == OP_FUNCTION && x.len() >= 3 && x[2] != ent).then(|| (x[2], x[1]))
        })
        .collect();

    let mut helpers = FxHashSet::default();
    for (fid, ret_ty) in fns {
        let (a, e) = m.function_range(fid)?;
        let body = &m.ins[a..=e];
        let mut params = Vec::new();
        let mut ptype = Vec::new();
        for &sp in body {
            let x = m.span_words(sp);
            if (x[0] & 0xffff) == OP_FUNCTION_PARAMETER && x.len() >= 3 {
                ptype.push(x[1]);
                params.push(x[2]);
            }
        }
        if params.is_empty() || ptype[0] != ret_ty {
            continue;
        }
        let labels: Vec<usize> = body
            .iter()
            .enumerate()
            .filter_map(|(i, &sp)| ((m.words[sp.off as usize] & 0xffff) == OP_LABEL).then_some(i))
            .collect();
        if labels.len() < 2 {
            continue;
        }
        let first = &body[labels[0] + 1..labels[1]];
        let Some(&term_sp) = first.last() else {
            continue;
        };
        let term = m.span_words(term_sp);
        if (term[0] & 0xffff) != OP_BRANCH_CONDITIONAL || term.len() < 3 {
            continue;
        }
        let mut defs: FxHashMap<u32, InsSpan> = FxHashMap::default();
        for &sp in first {
            let y = m.span_words(sp);
            if y.len() > 2 {
                defs.insert(y[2], sp);
            }
        }
        let Some(&cmp_sp) = defs.get(&term[1]) else {
            continue;
        };
        let cmp = m.span_words(cmp_sp);
        if (cmp[0] & 0xffff) != OP_FORD_EQUAL || cmp.len() < 5 {
            continue;
        }
        let scale_load = |v: u32| -> bool {
            let Some(&ysp) = defs.get(&v) else {
                return false;
            };
            let mut y = m.span_words(ysp);
            if (y[0] & 0xffff) == OP_EXT_INST
                && y.len() >= 6
                && glsl.contains(&y[3])
                && y[4] == GLSL_FABS
            {
                let Some(&y2sp) = defs.get(&y[5]) else {
                    return false;
                };
                y = m.span_words(y2sp);
            }
            if (y[0] & 0xffff) != OP_LOAD || y.len() < 4 {
                return false;
            }
            let Some(&ac_sp) = defs.get(&y[3]) else {
                return false;
            };
            let ac = m.span_words(ac_sp);
            matches!(ac[0] & 0xffff, OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN)
                && ac.len() > 4
                && sup.contains(&ac[3])
                && m.const_int(ac[4]) == Some(SUPPORT_RENDER_SCALE)
        };
        if !((ones.contains(&cmp[3]) && scale_load(cmp[4]))
            || (ones.contains(&cmp[4]) && scale_load(cmp[3])))
        {
            continue;
        }
        let t_lbl = labels
            .iter()
            .copied()
            .find(|&i| m.span_words(body[i])[1] == term[2]);
        let Some(t) = t_lbl else {
            continue;
        };
        if t + 1 >= body.len() {
            continue;
        }
        let ret = m.span_words(body[t + 1]);
        if (ret[0] & 0xffff) != OP_RETURN_VALUE || ret.len() < 2 || ret[1] != params[0] {
            continue;
        }
        helpers.insert(fid);
    }

    if helpers.is_empty() {
        return Ok(0);
    }

    let mut n = 0usize;
    for k in 0..m.ins.len() {
        let sp = m.ins[k];
        let x = m.span_words(sp);
        if (x[0] & 0xffff) == OP_FUNCTION_CALL && x.len() >= 5 && helpers.contains(&x[3]) {
            let (ty, res, arg0) = (x[1], x[2], x[4]);
            let copy = m.push_words(&[op_word(4, OP_COPY_OBJECT), ty, res, arg0]);
            m.ins[k] = copy;
            n += 1;
        }
    }

    let called: FxHashSet<u32> = m
        .ins
        .iter()
        .filter_map(|&sp| {
            let x = m.span_words(sp);
            ((x[0] & 0xffff) == OP_FUNCTION_CALL && x.len() >= 4).then(|| x[3])
        })
        .collect();

    for f in helpers.difference(&called) {
        let (a, e) = m.function_range(*f)?;
        m.ins.drain(a..=e);
        m.retain_ins(|x| !((x[0] & 0xffff) == OP_NAME && x.len() >= 2 && x[1] == *f));
    }
    m.reindex();
    Ok(n)
}

/// Fold an unrolled binary search over the GMEM_MAP pool table into a single `DontUnroll` loop.
pub fn loop_pool_search(m: &mut SpvModule) -> SpvResult<usize> {
    if let Some(needs) = m.needs {
        if (needs & SPV_NEED_LOOP_POOL) == 0 {
            return Ok(0);
        }
    }
    let ent = m.entry_function()?;
    let i32b = m.find_type(OP_TYPE_BOOL, &[]);
    let non_entry_fns: Vec<u32> = m
        .ins
        .iter()
        .filter_map(|&sp| {
            let x = m.span_words(sp);
            ((x[0] & 0xffff) == OP_FUNCTION && x.len() >= 3 && x[2] != ent).then(|| x[2])
        })
        .collect();

    let mut done = 0usize;
    for f in non_entry_fns {
        let (a, e) = m.function_range(f)?;
        let body: Vec<InsSpan> = m.ins[a..=e].to_vec();
        if !body
            .iter()
            .any(|&sp| (m.words[sp.off as usize] & 0xffff) == OP_CONVERT_U_TO_PTR)
        {
            continue;
        }
        let mut at: FxHashMap<u32, usize> = FxHashMap::default();
        for (k, &sp) in body.iter().enumerate() {
            let x = m.span_words(sp);
            let op = x[0] & 0xffff;
            if x.len() > 2 && !is_no_result_op(op) && op != OP_LABEL {
                at.insert(x[2], k);
            }
        }
        let const_of = |id: u32| -> Option<u32> {
            m.consts
                .get(&id)
                .and_then(|(_, v)| (v.len() == 1).then(|| v[0]))
        };
        let step_of = |s: &[u32], prev: u32| -> Option<(usize, u32)> {
            if (s[0] & 0xffff) != OP_SELECT || s.len() != 6 || s[5] != prev {
                return None;
            }
            let &ti = at.get(&s[4])?;
            let t = m.span_words(body[ti]);
            if (t[0] & 0xffff) != OP_IADD || t.len() < 5 || t[3] != prev {
                return None;
            }
            Some((ti, const_of(t[4])?))
        };

        let mut chain: Option<Vec<(usize, usize, u32)>> = None;
        for (k, &sp) in body.iter().enumerate() {
            let s = m.span_words(sp);
            if (s[0] & 0xffff) != OP_SELECT || s.len() != 6 || const_of(s[5]) != Some(0) {
                continue;
            }
            let Some(st) = step_of(s, s[5]) else {
                continue;
            };
            let mut ch = vec![(st.0, k, st.1)];
            loop {
                let last_sel_res = m.span_words(body[ch.last().map_or(0, |c| c.1)])[2];
                let start_j = ch.last().map_or(0, |c| c.1) + 1;
                let nxt = (start_j..body.len()).find(|&j| {
                    let y = m.span_words(body[j]);
                    (y[0] & 0xffff) == OP_SELECT && y.len() == 6 && y[5] == last_sel_res
                });
                let Some(nxt_j) = nxt else {
                    break;
                };
                let Some(st2) = step_of(m.span_words(body[nxt_j]), last_sel_res) else {
                    break;
                };
                ch.push((st2.0, nxt_j, st2.1));
            }
            if ch.len() >= 2 {
                chain = Some(ch);
                break;
            }
        }

        let Some(chain) = chain else {
            continue;
        };
        let n = chain.len();
        let ity = m.span_words(body[chain[0].1])[1];
        let step0 = chain[0].2;
        if chain.iter().enumerate().any(|(k, c)| c.2 != (step0 >> k)) || chain[n - 1].2 != 1 {
            continue;
        }
        if (0..n - 1).any(|k| chain[k + 1].0 != chain[k].1 + 1) {
            continue;
        }
        let (lo_k, hi_k) = (chain[0].0, chain[n - 1].1);
        if (lo_k..=hi_k).any(|j| {
            let op = m.words[body[j].off as usize] & 0xffff;
            matches!(op, OP_LABEL | OP_STORE | OP_FUNCTION_CALL) || is_no_result_op(op)
        }) {
            continue;
        }
        let defs: FxHashSet<u32> = (lo_k..=hi_k).map(|j| m.span_words(body[j])[2]).collect();
        let last = m.span_words(body[hi_k])[2];
        let escaped = body[..lo_k]
            .iter()
            .chain(body[hi_k + 1..].iter())
            .any(|&sp| {
                m.span_words(sp)
                    .iter()
                    .skip(1)
                    .any(|&w| w != last && defs.contains(&w))
            });
        if escaped {
            continue;
        }
        let s1 = m.span_words(body[chain[0].1])[2];
        let mut tpl: Vec<Vec<u32>> = body[chain[1].0..=chain[1].1]
            .iter()
            .map(|&sp| m.span_words(sp).to_vec())
            .collect();
        let tdefs: FxHashSet<u32> = tpl.iter().map(|x| x[2]).collect();
        if tpl.iter().any(|x| {
            x.iter()
                .skip(3)
                .any(|&w| defs.contains(&w) && !tdefs.contains(&w) && w != s1)
        }) {
            continue;
        }

        // Declarations first (moves function indices).
        let pty = m.add_type(OP_TYPE_POINTER, &[SC_FUNCTION, ity]);
        let bty = i32b.unwrap_or_else(|| m.add_type(OP_TYPE_BOOL, &[]));
        let c0 = m.add_const(ity, 0);
        let c1 = m.add_const(ity, 1);
        let cstart = m.add_const(ity, step0);

        let vlo = m.new_id();
        let vst = m.new_id();
        let lbl_h = m.new_id();
        let lbl_b = m.new_id();
        let lbl_c = m.new_id();
        let lbl_m = m.new_id();
        let lo = m.new_id();
        let st = m.new_id();
        let snew = m.new_id();
        let stn = m.new_id();
        let more = m.new_id();

        for x in &mut tpl {
            for w in x.iter_mut().skip(3) {
                if *w == s1 {
                    *w = lo;
                }
            }
        }
        tpl[0][4] = st;
        if let Some(last_tpl) = tpl.last_mut() {
            last_tpl[2] = snew;
        }

        let (a, e) = m.function_range(f)?;
        let mut body = m.ins[a..=e].to_vec();

        let mut loop_ins: Vec<InsSpan> = Vec::with_capacity(18 + tpl.len());
        loop_ins.push(m.push_words(&[op_word(3, OP_STORE), vlo, c0]));
        loop_ins.push(m.push_words(&[op_word(3, OP_STORE), vst, cstart]));
        loop_ins.push(m.push_words(&[op_word(2, OP_BRANCH), lbl_h]));
        loop_ins.push(m.push_words(&[op_word(2, OP_LABEL), lbl_h]));
        loop_ins.push(m.push_words(&[op_word(4, OP_LOOP_MERGE), lbl_m, lbl_c, LOOP_DONT_UNROLL]));
        loop_ins.push(m.push_words(&[op_word(2, OP_BRANCH), lbl_b]));
        loop_ins.push(m.push_words(&[op_word(2, OP_LABEL), lbl_b]));
        loop_ins.push(m.push_words(&[op_word(4, OP_LOAD), ity, lo, vlo]));
        loop_ins.push(m.push_words(&[op_word(4, OP_LOAD), ity, st, vst]));
        for inst in &tpl {
            loop_ins.push(m.push_words(inst));
        }
        loop_ins.push(m.push_words(&[op_word(3, OP_STORE), vlo, snew]));
        loop_ins.push(m.push_words(&[op_word(5, OP_SHR_LOGICAL), ity, stn, st, c1]));
        loop_ins.push(m.push_words(&[op_word(3, OP_STORE), vst, stn]));
        loop_ins.push(m.push_words(&[op_word(5, OP_INOT_EQUAL), bty, more, stn, c0]));
        loop_ins.push(m.push_words(&[op_word(2, OP_BRANCH), lbl_c]));
        loop_ins.push(m.push_words(&[op_word(2, OP_LABEL), lbl_c]));
        loop_ins.push(m.push_words(&[op_word(4, OP_BRANCH_CONDITIONAL), more, lbl_h, lbl_m]));
        loop_ins.push(m.push_words(&[op_word(2, OP_LABEL), lbl_m]));
        loop_ins.push(m.push_words(&[op_word(4, OP_LOAD), ity, last, vlo]));

        let pre = (0..=lo_k)
            .rev()
            .find_map(|j| {
                let x = m.span_words(body[j]);
                ((x[0] & 0xffff) == OP_LABEL && x.len() >= 2).then(|| x[1])
            })
            .unwrap_or(0);
        for &sp in &body {
            let x = m.span_words_mut(sp);
            if (x[0] & 0xffff) == OP_PHI {
                let mut i = 4;
                while i < x.len() {
                    if x[i] == pre {
                        x[i] = lbl_m;
                    }
                    i += 2;
                }
            }
        }

        body.splice(lo_k..=hi_k, loop_ins);
        if let Some(k0) = body
            .iter()
            .position(|&sp| (m.words[sp.off as usize] & 0xffff) == OP_LABEL)
        {
            let v1 = m.push_words(&[op_word(4, OP_VARIABLE), pty, vlo, SC_FUNCTION]);
            let v2 = m.push_words(&[op_word(4, OP_VARIABLE), pty, vst, SC_FUNCTION]);
            body.splice(k0 + 1..k0 + 1, [v1, v2]);
        }

        m.ins.splice(a..=e, body);
        let gone: FxHashSet<u32> = defs
            .into_iter()
            .filter(|id| !tdefs.contains(id) && *id != last)
            .collect();
        m.retain_ins(|x| {
            !(matches!(x[0] & 0xffff, OP_NAME | OP_DECORATE)
                && x.len() >= 2
                && gone.contains(&x[1]))
        });
        done += 1;
    }

    if done > 0 {
        m.reindex();
    }
    Ok(done)
}

/// Sparse fallback for `_promote` when `bound > SPV_MAX_BOUND`.
fn promote_locals_sparse(m: &mut SpvModule, scratch: &mut SpvScratch) {
    let n_ins = m.ins.len();
    let mut fn_spans: Vec<(usize, usize)> = Vec::new();
    let mut first_fn: Option<usize> = None;
    let mut i = 0usize;
    while i < n_ins {
        if m.ins_op(i) == OP_FUNCTION {
            if first_fn.is_none() {
                first_fn = Some(i);
            }
            let a = i;
            i += 1;
            while i < n_ins && m.ins_op(i) != OP_FUNCTION_END {
                i += 1;
            }
            if i < n_ins {
                fn_spans.push((a, i));
            }
        }
        i += 1;
    }
    let Some(first_fn) = first_fn else {
        return;
    };

    let mut all_good: FxHashSet<u32> = FxHashSet::default();
    let mut new_bodies: FxHashMap<usize, Vec<InsSpan>> = FxHashMap::default();

    for &(a, e) in &fn_spans {
        let mut body: Vec<InsSpan> = m.ins[a..=e].to_vec();
        let mut fvars: FxHashSet<u32> = body
            .iter()
            .filter_map(|&sp| {
                let x = m.span_words(sp);
                ((x[0] & 0xffff) == OP_VARIABLE
                    && x.len() == 4
                    && x[3] == SC_FUNCTION
                    && !m.decos.contains_key(&x[2]))
                .then(|| x[2])
            })
            .collect();
        if fvars.is_empty() {
            continue;
        }

        let mut dom_ok = false;
        let mut lbl_to_blk: FxHashMap<u32, u32> = FxHashMap::default();
        let mut always_bad: FxHashSet<u32> = FxHashSet::default();
        let mut changed_fn = false;

        while !fvars.is_empty() {
            let need_cfg = !dom_ok;
            let mut raw_edges: Vec<(u32, u32)> = Vec::new();
            let mut cur_blk = 0u32;
            let mut has_blk = false;
            let mut bad: FxHashSet<u32> = FxHashSet::default();
            let mut stores: FxHashMap<u32, (u32, usize, u32)> = FxHashMap::default();
            let mut loads: FxHashMap<u32, Vec<(u32, usize, u32)>> = FxHashMap::default();

            if need_cfg {
                lbl_to_blk.clear();
            }

            for (idx, &sp) in body.iter().enumerate() {
                let x = m.span_words(sp);
                let op = x[0] & 0xffff;
                if op == OP_LABEL && x.len() >= 2 {
                    if need_cfg {
                        cur_blk = lbl_to_blk.len() as u32;
                        lbl_to_blk.insert(x[1], cur_blk);
                    } else {
                        cur_blk = lbl_to_blk.get(&x[1]).copied().unwrap_or(0);
                    }
                    has_blk = true;
                    continue;
                }
                if op == OP_BRANCH {
                    if need_cfg && has_blk && x.len() >= 2 {
                        raw_edges.push((cur_blk, x[1]));
                    }
                    continue;
                }
                if op == OP_BRANCH_CONDITIONAL {
                    if need_cfg && has_blk && x.len() >= 4 {
                        raw_edges.push((cur_blk, x[2]));
                        raw_edges.push((cur_blk, x[3]));
                    }
                    continue;
                }
                if op == OP_SWITCH {
                    if need_cfg && has_blk && x.len() >= 3 {
                        raw_edges.push((cur_blk, x[2]));
                        let mut j = 4;
                        while j < x.len() {
                            raw_edges.push((cur_blk, x[j]));
                            j += 2;
                        }
                    }
                    continue;
                }
                if op == OP_RETURN || op == OP_FUNCTION_END {
                    continue;
                }
                if op == OP_VARIABLE && x.len() >= 3 && fvars.contains(&x[2]) {
                    continue;
                }
                if op == OP_STORE && x.len() == 3 && fvars.contains(&x[1]) && !fvars.contains(&x[2])
                {
                    let v = x[1];
                    if let std::collections::hash_map::Entry::Vacant(e) = stores.entry(v) {
                        e.insert((cur_blk, idx, x[2]));
                    } else {
                        bad.insert(v);
                    }
                    continue;
                }
                if op == OP_LOAD && x.len() == 4 && fvars.contains(&x[3]) {
                    loads.entry(x[3]).or_default().push((cur_blk, idx, x[2]));
                    continue;
                }
                for &w in x.iter().skip(1) {
                    if fvars.contains(&w) {
                        bad.insert(w);
                    }
                }
            }

            if need_cfg && lbl_to_blk.is_empty() {
                break;
            }
            always_bad.extend(bad.iter().copied());
            let cand: Vec<u32> = fvars.iter().copied().filter(|v| !bad.contains(v)).collect();
            if cand.is_empty() {
                break;
            }
            if need_cfg {
                let edges: Vec<CfgEdge> = raw_edges
                    .into_iter()
                    .filter_map(|(from, to_lbl)| {
                        lbl_to_blk.get(&to_lbl).map(|&to| CfgEdge { from, to })
                    })
                    .collect();
                scratch
                    .dom_scratch
                    .build(&mut scratch.dom, lbl_to_blk.len() as u32, &edges);
                dom_ok = true;
            }

            let mut good: FxHashSet<u32> = FxHashSet::default();
            let mut remap: FxHashMap<u32, u32> = FxHashMap::default();
            for v in cand {
                let ls = loads.get(&v);
                let Some(&(sblk, sidx, val)) = stores.get(&v) else {
                    if ls.is_none_or(Vec::is_empty) {
                        good.insert(v);
                    }
                    continue;
                };
                let ok = ls.is_none_or(|list| {
                    list.iter().all(|&(lblk, lidx, _)| {
                        (lblk == sblk && lidx > sidx)
                            || (lblk != sblk && scratch.dom.dominates(sblk, lblk))
                    })
                });
                if ok {
                    good.insert(v);
                    if let Some(list) = ls {
                        for &(_, _, lres) in list {
                            remap.insert(lres, val);
                        }
                    }
                }
            }
            if good.is_empty() {
                break;
            }
            if !remap.is_empty() {
                let keys: Vec<u32> = remap.keys().copied().collect();
                for k in keys {
                    let mut v = remap[&k];
                    let mut steps = 0usize;
                    while let Some(&nv) = remap.get(&v) {
                        v = nv;
                        steps += 1;
                        if steps > remap.len() {
                            break;
                        }
                    }
                    remap.insert(k, v);
                }
            }

            let mut out = Vec::with_capacity(body.len());
            for sp in body {
                let x = m.span_words(sp);
                let op = x[0] & 0xffff;
                if op == OP_VARIABLE && x.len() >= 3 && good.contains(&x[2]) {
                    continue;
                }
                if op == OP_STORE && x.len() == 3 && good.contains(&x[1]) {
                    continue;
                }
                if op == OP_LOAD && x.len() == 4 && good.contains(&x[3]) {
                    continue;
                }
                if !remap.is_empty() {
                    remap_operands_map(m.span_words_mut(sp), &remap);
                }
                out.push(sp);
            }
            body = out;
            all_good.extend(good.iter().copied());
            fvars.retain(|v| !good.contains(v) && !always_bad.contains(v));
            changed_fn = true;
        }
        if changed_fn {
            new_bodies.insert(a, body);
        }
    }

    if new_bodies.is_empty() {
        return;
    }

    let mut rebuilt = Vec::with_capacity(m.ins.len());
    for &sp in &m.ins[..first_fn] {
        let x = m.span_words(sp);
        if matches!(x[0] & 0xffff, OP_NAME | OP_DECORATE)
            && x.len() >= 2
            && all_good.contains(&x[1])
        {
            continue;
        }
        rebuilt.push(sp);
    }
    let mut pos = first_fn;
    for &(a, e) in &fn_spans {
        if a > pos {
            rebuilt.extend_from_slice(&m.ins[pos..a]);
        }
        if let Some(nb) = new_bodies.remove(&a) {
            rebuilt.extend(nb);
        } else {
            rebuilt.extend_from_slice(&m.ins[a..=e]);
        }
        pos = e + 1;
    }
    if pos < n_ins {
        rebuilt.extend_from_slice(&m.ins[pos..]);
    }
    m.ins = rebuilt;
    for v in all_good {
        m.names.remove(&v);
        m.vars.remove(&v);
    }
}

fn run_promote_once(m: &mut SpvModule, scratch: &mut SpvScratch) -> SpvResult<()> {
    if !m.vars.values().any(|&(_, sc)| sc == SC_FUNCTION) {
        return Ok(());
    }
    let raw_words = m.to_words();
    match promote_locals_flat(&raw_words, scratch) {
        PromoteFlatOutcome::Unchanged => Ok(()),
        PromoteFlatOutcome::Rewritten { words, .. } => {
            let needs = m.needs;
            let mut next = SpvModule::from_words(&words)?;
            next.needs = needs;
            *m = next;
            Ok(())
        }
        PromoteFlatOutcome::Fallback => {
            promote_locals_sparse(m, scratch);
            Ok(())
        }
    }
}

/// Lower image offsets, simplify GlobalToStorage helpers, and promote single-store `Function`
/// variables whose store dominates all loads (repeating once if a second helper simplification hits).
pub fn promote_locals(m: &mut SpvModule, scratch: &mut SpvScratch) -> SpvResult<()> {
    lower_image_offsets(m)?;
    simplify_helpers(m)?;
    run_promote_once(m, scratch)?;
    if simplify_helpers(m)? {
        run_promote_once(m, scratch)?;
    }
    Ok(())
}
