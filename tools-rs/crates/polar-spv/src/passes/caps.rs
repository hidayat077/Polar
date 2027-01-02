//! Capability cleanup, NaN-safe math, and TXQ component clamping passes.

use std::collections::BTreeSet;

use crate::ir::{FxHashMap, FxHashSet};

use crate::consts::*;
use crate::ir::{op_word, spv_str_eq, SpvModule};

/// Drop unused `Float64`, fragment shader interlock, and subgroup capabilities (and interlock
/// extension/modes when unused). Returns sorted names of dropped capabilities.
pub fn strip_unused_caps(m: &mut SpvModule) -> Vec<String> {
    let caps_set: FxHashSet<u32> = m.caps.iter().copied().collect();
    let chk_f64 = caps_set.contains(&CAP_FLOAT64);
    let chk_il = caps_set.iter().any(|&c| is_interlock_cap(c));
    let chk_sg = caps_set.iter().any(|&c| is_subgroup_cap(c));
    if !(chk_f64 || chk_il || chk_sg) {
        return Vec::new();
    }

    let mut has_f64 = !chk_f64;
    let mut has_il = !chk_il;
    let mut has_sg = !chk_sg
        || m.decos.values().any(|d| {
            d.get(&DEC_BUILTIN)
                .and_then(|v| v.first().copied())
                .is_some_and(is_subgroup_builtin)
        });

    if !(has_f64 && has_il && has_sg) {
        for &span in &m.ins {
            let x = m.span_words(span);
            let op = x[0] & 0xffff;
            if !has_f64 && op == OP_TYPE_FLOAT && x.len() >= 3 && x[2] == 64 {
                has_f64 = true;
            } else if !has_il && is_interlock_op(op) {
                has_il = true;
            } else if !has_sg
                && (is_subgroup_op(op)
                    || (op == OP_MEMBER_DECORATE
                        && x.len() >= 5
                        && x[3] == DEC_BUILTIN
                        && is_subgroup_builtin(x[4])))
            {
                has_sg = true;
            }
            if has_f64 && has_il && has_sg {
                break;
            }
        }
    }

    let mut drop: FxHashSet<u32> = FxHashSet::default();
    if !has_f64 && caps_set.contains(&CAP_FLOAT64) {
        drop.insert(CAP_FLOAT64);
    }
    if !has_il {
        for &c in &caps_set {
            if is_interlock_cap(c) {
                drop.insert(c);
            }
        }
    }
    if !has_sg {
        for &c in &caps_set {
            if is_subgroup_cap(c) {
                drop.insert(c);
            }
        }
    }
    if drop.is_empty() {
        return Vec::new();
    }

    let drop_il = drop.iter().any(|&c| is_interlock_cap(c));
    let mut keep = Vec::with_capacity(m.ins.len());
    for &span in &m.ins {
        let x = m.span_words(span);
        let op = x[0] & 0xffff;
        if op == OP_CAPABILITY && x.len() >= 2 && drop.contains(&x[1]) {
            continue;
        }
        if drop_il
            && op == OP_EXTENSION
            && x.len() >= 2
            && spv_str_eq(&x[1..], "SPV_EXT_fragment_shader_interlock")
        {
            continue;
        }
        if drop_il && op == OP_EXECUTION_MODE && x.len() >= 3 && is_interlock_mode(x[2]) {
            continue;
        }
        keep.push(span);
    }
    m.ins = keep;
    m.caps.retain(|c| !drop.contains(c));
    if drop_il {
        m.exts.retain(|e| e != "SPV_EXT_fragment_shader_interlock");
        m.modes
            .retain(|md| md.first().copied().is_none_or(|v| !is_interlock_mode(v)));
    }
    let mut names: Vec<String> = drop.into_iter().map(cap_name_or_id).collect();
    names.sort();
    names
}

/// Add `StorageImageReadWithoutFormat` / `StorageImageWriteWithoutFormat` capabilities when a
/// formatless (`Unknown`) storage image is read or written. Returns sorted names of added caps.
pub fn formatless_storage_caps(m: &mut SpvModule) -> Vec<String> {
    if let Some(needs) = m.needs {
        if (needs & SPV_NEED_FORMATLESS_CAPS) == 0 {
            return Vec::new();
        }
    }
    let mut imgs = FxHashSet::default();
    for (&id, &span) in m.types.iter() {
        let x = m.span_words(span);
        if (x[0] & 0xffff) == OP_TYPE_IMAGE && x.len() >= 9 && x[7] == 2 && x[8] == 0 {
            imgs.insert(id);
        }
    }
    if imgs.is_empty() {
        return Vec::new();
    }

    let mut typed = FxHashSet::default();
    for &span in &m.ins {
        let x = m.span_words(span);
        if (x[0] & 0xffff) == OP_LOAD && x.len() >= 3 && imgs.contains(&x[1]) {
            typed.insert(x[2]);
        }
    }

    let mut need = BTreeSet::new();
    for &span in &m.ins {
        let x = m.span_words(span);
        let op = x[0] & 0xffff;
        if op == OP_IMAGE_READ && x.len() >= 4 && typed.contains(&x[3]) {
            need.insert(CAP_READ_WITHOUT_FORMAT);
        } else if op == OP_IMAGE_WRITE && x.len() >= 2 && typed.contains(&x[1]) {
            need.insert(CAP_WRITE_WITHOUT_FORMAT);
        }
    }
    for &c in &m.caps {
        need.remove(&c);
    }
    if need.is_empty() {
        return Vec::new();
    }

    let Some(last_cap) = m
        .ins
        .iter()
        .rposition(|&sp| (m.words[sp.off as usize] & 0xffff) == OP_CAPABILITY)
    else {
        return Vec::new();
    };
    let at = last_cap + 1;
    // Matches Python: `for c in sorted(need): m.ins.insert(at, [2 << 16 | OP_CAPABILITY, c])`
    for &c in &need {
        let span = m.push_words(&[op_word(2, OP_CAPABILITY), c]);
        m.ins.insert(at, span);
    }
    m.reindex();
    let mut names: Vec<String> = need.into_iter().map(cap_name_or_id).collect();
    names.sort();
    names
}

/// Clamp scalar float32 `GLSL.std.450 InverseSqrt(x)` input with `NMax(x, 0x00800000)`.
/// Returns number of instructions rewritten.
pub fn safe_inversesqrt(m: &mut SpvModule) -> usize {
    let glsl = m.ins.iter().find_map(|&span| {
        let x = m.span_words(span);
        ((x[0] & 0xffff) == OP_EXT_INST_IMPORT
            && x.len() >= 3
            && spv_str_eq(&x[2..], "GLSL.std.450"))
        .then(|| x[1])
    });
    let Some(glsl) = glsl else {
        return 0;
    };
    let Some(ft) = m.find_type(OP_TYPE_FLOAT, &[32]) else {
        return 0;
    };

    let mut sites: Vec<usize> = Vec::new();
    for (k, &span) in m.ins.iter().enumerate() {
        let x = m.span_words(span);
        if x.len() == 6
            && (x[0] & 0xffff) == OP_EXT_INST
            && x[1] == ft
            && x[3] == glsl
            && x[4] == GLSL_INVERSE_SQRT
        {
            sites.push(k);
        }
    }
    if sites.is_empty() {
        return 0;
    }

    let prev_len = m.ins.len();
    let tiny = m.add_const(ft, 0x0080_0000);
    let delta = m.ins.len() - prev_len;
    if delta > 0 {
        for s in &mut sites {
            *s += delta;
        }
    }

    let mut out = Vec::with_capacity(m.ins.len() + sites.len());
    let mut prev = 0usize;
    for &k in &sites {
        out.extend_from_slice(&m.ins[prev..k]);
        let x = m.ins_words(k);
        let (w0, w1, w2, w3, w4, w5) = (x[0], x[1], x[2], x[3], x[4], x[5]);
        let r = m.new_id();
        let nmax = m.push_words(&[op_word(7, OP_EXT_INST), ft, r, glsl, GLSL_NMAX, w5, tiny]);
        let rsq = m.push_words(&[w0, w1, w2, w3, w4, r]);
        out.push(nmax);
        out.push(rsq);
        prev = k + 1;
    }
    out.extend_from_slice(&m.ins[prev..]);
    m.ins = out;
    sites.len()
}

/// Rewrite float `GLSL.std.450` `FMin`/`FMax`/`FClamp` to NaN-propagating `NMin`/`NMax`/`NClamp`.
/// Returns number of instructions rewritten.
pub fn precise_minmax(m: &mut SpvModule) -> usize {
    let mut glsl = FxHashSet::default();
    for &span in &m.ins {
        let x = m.span_words(span);
        if (x[0] & 0xffff) == OP_EXT_INST_IMPORT
            && x.len() >= 3
            && spv_str_eq(&x[2..], "GLSL.std.450")
        {
            glsl.insert(x[1]);
        }
    }
    if glsl.is_empty() {
        return 0;
    }

    let mut n = 0usize;
    for k in 0..m.ins.len() {
        let span = m.ins[k];
        let x = m.span_words(span);
        if (x[0] & 0xffff) == OP_EXT_INST && x.len() >= 5 && glsl.contains(&x[3]) {
            if let Some(new_ext) = glsl_precise_op(x[4]) {
                let ty = x[1];
                if m.op(ty) != Some(OP_TYPE_INT) && m.op(m.scalar_of(ty)) == Some(OP_TYPE_FLOAT) {
                    m.span_words_mut(span)[4] = new_ext;
                    n += 1;
                }
            }
        }
    }
    n
}

/// Replace out-of-bounds `OpCompositeExtract` on `OpImageQuerySize{Lod}` with constant `1`.
/// Returns number of components replaced.
pub fn txq_extra_components(m: &mut SpvModule) -> usize {
    let mut sizes = FxHashMap::default();
    for &span in &m.ins {
        let x = m.span_words(span);
        let op = x[0] & 0xffff;
        if (op == OP_IMAGE_QUERY_SIZE_LOD || op == OP_IMAGE_QUERY_SIZE) && x.len() >= 4 {
            sizes.insert(x[2], x[1]);
        }
    }
    if sizes.is_empty() {
        return 0;
    }
    let Some(i32_ty) = m.find_type(OP_TYPE_INT, &[32, 1]) else {
        return 0;
    };

    let mut bad = Vec::new();
    for (k, &span) in m.ins.iter().enumerate() {
        let x = m.span_words(span);
        if (x[0] & 0xffff) == OP_COMPOSITE_EXTRACT && x.len() == 5 && x[1] == i32_ty {
            if let Some(&t) = sizes.get(&x[3]) {
                let ncomp = if m.op(t) == Some(OP_TYPE_VECTOR) {
                    m.type_words(t)
                        .and_then(|tw| tw.get(3).copied())
                        .unwrap_or(1)
                } else {
                    1
                };
                if x[4] >= ncomp {
                    bad.push(k);
                }
            }
        }
    }
    if bad.is_empty() {
        return 0;
    }

    let prev_len = m.ins.len();
    let one = m.add_const(i32_ty, 1);
    let delta = m.ins.len() - prev_len;
    for k in &bad {
        let idx = *k + delta;
        let x = m.ins_words(idx);
        let (ty, res) = (x[1], x[2]);
        let copy = m.push_words(&[op_word(4, OP_COPY_OBJECT), ty, res, one]);
        m.ins[idx] = copy;
    }
    bad.len()
}
