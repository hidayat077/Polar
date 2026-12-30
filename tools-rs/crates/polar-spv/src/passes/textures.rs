//! Texture, image, and descriptor-indexing SPIR-V passes.

use std::collections::BTreeSet;

use crate::ir::{FxHashMap, FxHashSet};

use crate::consts::*;
use crate::error::SpvResult;
use crate::ir::{lit_string, op_word, spv_str_eq, InsSpan, SpvModule};
use crate::passes::ensure_glsl;

/// Rewrite `OpTypeSampledImage(OpTypeImage Buffer)` to plain `OpTypeImage Buffer`
/// (`UNIFORM_TEXEL_BUFFER`) when loads are only unpacked via `OpImage`.
pub fn buffer_textures_split(m: &mut SpvModule) -> usize {
    if let Some(needs) = m.needs {
        if (needs & SPV_NEED_BUFFER_TEX) == 0 {
            return 0;
        }
    }
    let mut imgs = FxHashSet::default();
    for (&id, &sp) in m.types.iter() {
        let x = m.span_words(sp);
        if (x[0] & 0xffff) == OP_TYPE_IMAGE && x.len() >= 8 && x[3] == DIM_BUFFER && x[7] == 1 {
            imgs.insert(id);
        }
    }
    let mut si: FxHashMap<u32, u32> = FxHashMap::default();
    for (&id, &sp) in m.types.iter() {
        let x = m.span_words(sp);
        if (x[0] & 0xffff) == OP_TYPE_SAMPLED_IMAGE && x.len() >= 3 && imgs.contains(&x[2]) {
            si.insert(id, x[2]);
        }
    }
    if si.is_empty() {
        return 0;
    }

    let mut loaded = FxHashSet::default();
    for &sp in &m.ins {
        let x = m.span_words(sp);
        let op = x[0] & 0xffff;
        if (op == OP_LOAD || op == OP_SAMPLED_IMAGE) && x.len() >= 3 && si.contains_key(&x[1]) {
            loaded.insert(x[2]);
        }
    }

    let mut body = false;
    for &sp in &m.ins {
        let x = m.span_words(sp);
        let op = x[0] & 0xffff;
        body = body || op == OP_FUNCTION;
        if !body
            || op == OP_LOAD
            || (op == OP_SAMPLED_IMAGE && x.len() >= 2 && si.contains_key(&x[1]))
            || (op == OP_IMAGE && x.len() == 4 && loaded.contains(&x[3]))
        {
            continue;
        }
        if (x.len() > 3
            && x[3..].iter().any(|w| loaded.contains(w))
            && !matches!(op, OP_STORE | OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN))
            || (op == OP_STORE && x.len() >= 3 && loaded.contains(&x[2]))
        {
            return 0;
        }
    }

    for k in 0..m.ins.len() {
        let sp = m.ins[k];
        let x = m.span_words(sp);
        let op = x[0] & 0xffff;
        if matches!(op, OP_TYPE_POINTER | OP_TYPE_ARRAY | OP_TYPE_RUNTIME_ARRAY) {
            let idx = if op == OP_TYPE_POINTER { 3 } else { 2 };
            if x.len() > idx {
                if let Some(&img_id) = si.get(&x[idx]) {
                    m.span_words_mut(sp)[idx] = img_id;
                }
            }
        } else if op == OP_LOAD && x.len() >= 2 {
            if let Some(&img_id) = si.get(&x[1]) {
                m.span_words_mut(sp)[1] = img_id;
            }
        } else if op == OP_SAMPLED_IMAGE && x.len() >= 4 {
            if let Some(&img_id) = si.get(&x[1]) {
                let (res, img_op) = (x[2], x[3]);
                let copy = m.push_words(&[op_word(4, OP_COPY_OBJECT), img_id, res, img_op]);
                m.ins[k] = copy;
            }
        } else if op == OP_IMAGE && x.len() >= 4 && loaded.contains(&x[3]) {
            m.span_words_mut(sp)[0] = op_word(4, OP_COPY_OBJECT);
        }
    }

    // Drop orphaned OpTypeSampledImage(Buffer) declarations (invalid in SPIR-V 1.6).
    let mut used = FxHashSet::default();
    for &sp in &m.ins {
        let x = m.span_words(sp);
        let op = x[0] & 0xffff;
        if op == OP_NAME || op == OP_DECORATE {
            continue;
        }
        let start = if (19..=39).contains(&op) { 2 } else { 1 };
        for &w in x.iter().skip(start) {
            used.insert(w);
        }
    }
    let old_ins = std::mem::take(&mut m.ins);
    m.ins = old_ins
        .into_iter()
        .filter(|&sp| {
            let x = m.span_words(sp);
            !((x[0] & 0xffff) == OP_TYPE_SAMPLED_IMAGE
                && x.len() >= 2
                && si.contains_key(&x[1])
                && !used.contains(&x[1]))
        })
        .collect();
    m.reindex();
    si.len()
}

/// Repair texture-query sampled-image loads from separate-sampler image array pointers.
pub fn query_image_loads(m: &mut SpvModule) -> usize {
    if let Some(needs) = m.needs {
        if (needs & SPV_NEED_QUERY_IMG_LOAD) == 0 {
            return 0;
        }
    }
    let mut si: FxHashMap<u32, u32> = FxHashMap::default();
    for (&id, &sp) in m.types.iter() {
        let x = m.span_words(sp);
        if (x[0] & 0xffff) == OP_TYPE_SAMPLED_IMAGE && x.len() >= 3 {
            si.insert(id, x[2]);
        }
    }
    if si.is_empty() {
        return 0;
    }

    let mut chains: FxHashMap<u32, InsSpan> = FxHashMap::default();
    for &sp in &m.ins {
        let x = m.span_words(sp);
        let op = x[0] & 0xffff;
        if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN) && x.len() > 3 {
            chains.insert(x[2], sp);
        }
    }

    let mut n = 0usize;
    let n_ins = m.ins.len();
    for k in 0..n_ins {
        let sp = m.ins[k];
        let (x1, x2, x3, img_ty) = {
            let x = m.span_words(sp);
            if (x[0] & 0xffff) != OP_LOAD || x.len() != 4 {
                continue;
            }
            let Some(&img_ty) = si.get(&x[1]) else {
                continue;
            };
            (x[1], x[2], x[3], img_ty)
        };
        let _ = x1;
        let Some(&ac_sp) = chains.get(&x3) else {
            continue;
        };
        let ac_pty = m.span_words(ac_sp)[1];
        let Some(pt) = m.type_words(ac_pty) else {
            continue;
        };
        if (pt[0] & 0xffff) != OP_TYPE_POINTER
            || pt.len() < 4
            || pt[2] != SC_UNIFORM_CONSTANT
            || pt[3] != img_ty
        {
            continue;
        }

        let mut uses = Vec::new();
        let mut all_valid = true;
        for (j, &ysp) in m.ins.iter().enumerate() {
            if j == k {
                continue;
            }
            let y = m.span_words(ysp);
            let yop = y[0] & 0xffff;
            let references = (y.len() > 3 && y[3..].contains(&x2))
                || (yop == OP_STORE && y.len() >= 3 && y[2] == x2);
            if !references {
                continue;
            }
            if yop != OP_IMAGE || y.len() != 4 || y[1] != img_ty {
                all_valid = false;
                break;
            }
            uses.push(ysp);
        }
        if uses.is_empty() || !all_valid {
            continue;
        }
        for ysp in uses {
            m.span_words_mut(ysp)[0] = op_word(4, OP_COPY_OBJECT);
        }
        m.span_words_mut(sp)[1] = img_ty;
        n += 1;
    }
    n
}

/// Mark dynamically indexed descriptor-array access chains and derived values with `NonUniform`.
pub fn nonuniform_arrays(m: &mut SpvModule) -> usize {
    if let Some(needs) = m.needs {
        if (needs & SPV_NEED_NONUNIFORM) == 0 {
            return 0;
        }
    }
    let mut arrays = FxHashSet::default();
    let mut storage = false;
    for (&vid, &(ptr, sc)) in m.vars.iter() {
        if sc != SC_UNIFORM_CONSTANT {
            continue;
        }
        let Ok((_, t)) = m.pointee(ptr) else {
            continue;
        };
        let (el, _) = m.strip_arrays(t);
        if matches!(m.op(t), Some(OP_TYPE_ARRAY | OP_TYPE_RUNTIME_ARRAY))
            && matches!(
                m.op(el),
                Some(OP_TYPE_IMAGE | OP_TYPE_SAMPLER | OP_TYPE_SAMPLED_IMAGE)
            )
        {
            arrays.insert(vid);
        }
    }

    let mut marked = FxHashSet::default();
    for &sp in &m.ins {
        let x = m.span_words(sp);
        let op = x[0] & 0xffff;
        if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN)
            && x.len() >= 4
            && arrays.contains(&x[3])
            && x[4..].iter().any(|i| !m.consts.contains_key(i))
        {
            marked.insert(x[2]);
            if let Some(&(ptr, _)) = m.vars.get(&x[3]) {
                if let Ok((_, t)) = m.pointee(ptr) {
                    let (el, _) = m.strip_arrays(t);
                    if m.op(el) == Some(OP_TYPE_IMAGE)
                        && m.type_words(el).and_then(|tw| tw.get(7).copied()) == Some(2)
                    {
                        storage = true;
                    }
                }
            }
        } else if (matches!(op, OP_LOAD | OP_COPY_OBJECT | OP_IMAGE)
            && x.len() >= 4
            && marked.contains(&x[3]))
            || (op == OP_SAMPLED_IMAGE
                && x.len() >= 5
                && (marked.contains(&x[3]) || marked.contains(&x[4])))
        {
            marked.insert(x[2]);
        }
    }

    let marked: BTreeSet<u32> = marked
        .into_iter()
        .filter(|id| {
            !m.decos
                .get(id)
                .is_some_and(|d| d.contains_key(&DEC_NON_UNIFORM))
        })
        .collect();
    if marked.is_empty() {
        return 0;
    }

    let mut add_caps = Vec::new();
    for c in [CAP_SHADER_NON_UNIFORM, CAP_SAMPLED_IMAGE_ARRAY_NU] {
        if !m.caps.contains(&c) {
            add_caps.push(c);
        }
    }
    if storage && !m.caps.contains(&CAP_STORAGE_IMAGE_ARRAY_NU) {
        add_caps.push(CAP_STORAGE_IMAGE_ARRAY_NU);
    }

    let k = m
        .ins
        .iter()
        .rposition(|&sp| (m.words[sp.off as usize] & 0xffff) == OP_CAPABILITY)
        .map_or(0, |idx| idx + 1);
    let cap_spans: Vec<InsSpan> = add_caps
        .iter()
        .map(|&c| m.push_words(&[op_word(2, OP_CAPABILITY), c]))
        .collect();
    let n_caps = cap_spans.len();
    m.ins.splice(k..k, cap_spans);

    if m.header[1] < 0x10500 && !m.exts.iter().any(|e| e == "SPV_EXT_descriptor_indexing") {
        let e = lit_string("SPV_EXT_descriptor_indexing");
        let mut inst = Vec::with_capacity(1 + e.len());
        inst.push(op_word(1 + e.len(), OP_EXTENSION));
        inst.extend_from_slice(&e);
        let sp = m.push_words(&inst);
        m.ins.insert(k + n_caps, sp);
    }

    let d = m
        .ins
        .iter()
        .rposition(|&sp| {
            matches!(
                m.words[sp.off as usize] & 0xffff,
                OP_DECORATE
                    | OP_MEMBER_DECORATE
                    | OP_NAME
                    | OP_MEMBER_NAME
                    | OP_STRING
                    | OP_SOURCE
                    | OP_SOURCE_EXTENSION
                    | OP_EXTENSION
                    | OP_CAPABILITY
                    | OP_EXT_INST_IMPORT
                    | OP_MEMORY_MODEL
                    | OP_ENTRY_POINT
                    | OP_EXECUTION_MODE
            )
        })
        .map_or(0, |idx| idx + 1);
    let deco_spans: Vec<InsSpan> = marked
        .iter()
        .map(|&id| m.push_words(&[op_word(3, OP_DECORATE), id, DEC_NON_UNIFORM]))
        .collect();
    m.ins.splice(d..d, deco_spans);
    m.reindex();
    marked.len()
}

/// Promote count-32 fallback storage image/texel arrays in `vids` to pool length (1048576) and
/// raise their `UMin(_, 31)` index clamps to `1048575`.
pub fn promote_pool_storage(m: &mut SpvModule, vids: &[u32]) -> usize {
    let glsl = m.ins.iter().find_map(|&sp| {
        let x = m.span_words(sp);
        ((x[0] & 0xffff) == OP_EXT_INST_IMPORT
            && x.len() >= 3
            && spv_str_eq(&x[2..], "GLSL.std.450"))
        .then(|| x[1])
    });
    let uint32 = m.find_type(OP_TYPE_INT, &[32, 0]);
    let (Some(glsl), Some(uint32)) = (glsl, uint32) else {
        return 0;
    };

    let mut defs: FxHashMap<u32, InsSpan> = FxHashMap::default();
    for &sp in &m.ins {
        let x = m.span_words(sp);
        let op = x[0] & 0xffff;
        if x.len() > 2
            && matches!(
                op,
                OP_EXT_INST | OP_BITCAST | OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN
            )
        {
            defs.insert(x[2], sp);
        }
    }

    let max_const = m.add_const(uint32, 1_048_575);
    let mut n = 0usize;

    for &vid in vids {
        let Some(&(ptr, sc)) = m.vars.get(&vid) else {
            continue;
        };
        if m.op(ptr) != Some(OP_TYPE_POINTER) {
            continue;
        }
        let arr = m
            .type_words(ptr)
            .and_then(|tw| tw.get(3).copied())
            .unwrap_or(0);
        if m.op(arr) != Some(OP_TYPE_ARRAY) {
            continue;
        }
        let arr_words = match m.type_words(arr) {
            Some(w) if w.len() >= 4 => [w[2], w[3]],
            _ => continue,
        };
        let len_is_32 = m
            .consts
            .get(&arr_words[1])
            .is_some_and(|(_, v)| v.as_slice() == [32]);
        if !len_is_32 {
            continue;
        }
        let elem = arr_words[0];

        let Some(vi) = m.ins.iter().position(|&sp| {
            let x = m.span_words(sp);
            (x[0] & 0xffff) == OP_VARIABLE && x.len() >= 3 && x[2] == vid
        }) else {
            continue;
        };

        let mut pool_const = m
            .consts
            .iter()
            .find_map(|(&id, (t, v))| (*t == uint32 && v.as_slice() == [1_048_576]).then_some(id));
        if let Some(pc) = pool_const {
            let pc_pos = m.ins.iter().position(|&sp| {
                let x = m.span_words(sp);
                x.len() > 2 && (x[0] & 0xffff) == OP_CONSTANT && x[2] == pc
            });
            if pc_pos.is_some_and(|p| p > vi) {
                pool_const = None;
            }
        }

        let mut decls = Vec::new();
        let pool_const = match pool_const {
            Some(pc) => pc,
            None => {
                let id = m.new_id();
                decls.push(m.push_words(&[op_word(4, OP_CONSTANT), uint32, id, 1_048_576]));
                id
            }
        };

        let existing_arr = m.find_type(OP_TYPE_ARRAY, &[elem, pool_const]);
        let arr_after = existing_arr.and_then(|id| {
            m.ins.iter().position(|&sp| {
                let x = m.span_words(sp);
                x.len() > 1 && x[1] == id
            })
        });
        let new_arr = match (existing_arr, arr_after) {
            (Some(id), Some(p)) if p <= vi => id,
            _ => {
                let id = m.new_id();
                decls.push(m.push_words(&[op_word(4, OP_TYPE_ARRAY), id, elem, pool_const]));
                id
            }
        };

        let existing_ptr = m.find_type(OP_TYPE_POINTER, &[sc, new_arr]);
        let ptr_after = existing_ptr.and_then(|id| {
            m.ins.iter().position(|&sp| {
                let x = m.span_words(sp);
                x.len() > 1 && x[1] == id
            })
        });
        let new_ptr = match (existing_ptr, ptr_after) {
            (Some(id), Some(p)) if p <= vi => id,
            _ => {
                let id = m.new_id();
                decls.push(m.push_words(&[op_word(4, OP_TYPE_POINTER), id, sc, new_arr]));
                id
            }
        };

        let n_decls = decls.len();
        m.ins.splice(vi..vi, decls);
        let var_sp = m.ins[vi + n_decls];
        m.span_words_mut(var_sp)[1] = new_ptr;
        m.vars.insert(vid, (new_ptr, sc));

        // Unwrap UMin(_, 31) clamp on every access chain indexing this variable.
        let ac_indices: Vec<u32> = m
            .ins
            .iter()
            .filter_map(|&sp| {
                let x = m.span_words(sp);
                let op = x[0] & 0xffff;
                ((op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN)
                    && x.len() >= 5
                    && x[3] == vid)
                    .then(|| x[4])
            })
            .collect();
        for mut idx in ac_indices {
            let mut seen = FxHashSet::default();
            while let Some(&dsp) = defs.get(&idx) {
                if !seen.insert(idx) {
                    break;
                }
                let d = m.span_words(dsp);
                let dop = d[0] & 0xffff;
                if dop == OP_BITCAST && d.len() >= 4 {
                    idx = d[3];
                    continue;
                }
                if dop == OP_EXT_INST
                    && d.len() >= 7
                    && d[3] == glsl
                    && d[4] == GLSL_UMIN
                    && m.consts
                        .get(&d[6])
                        .is_some_and(|(_, v)| v.as_slice() == [31])
                {
                    m.span_words_mut(dsp)[6] = max_const;
                }
                break;
            }
        }
        n += 1;
    }

    if n > 0 {
        m.reindex();
    }
    n
}

/// Lower dynamic `Offset` operands on `OpImageFetch` and `OpImageSample{,Dref}{Implicit,Explicit}Lod`.
pub fn lower_image_offsets(m: &mut SpvModule) -> SpvResult<bool> {
    if let Some(needs) = m.needs {
        if (needs & SPV_NEED_LOWER_IMG_OFF) == 0 {
            return Ok(false);
        }
    }
    let has_fetch_off = m.ins.iter().any(|&sp| {
        let x = m.span_words(sp);
        (x[0] & 0xffff) == OP_IMAGE_FETCH && x.len() >= 6 && (x[5] & 0x10) != 0
    });
    if !has_fetch_off {
        return lower_sample_offsets(m);
    }

    let mut type_of: FxHashMap<u32, u32> = FxHashMap::default();
    for &sp in &m.ins {
        let x = m.span_words(sp);
        if x.len() >= 3 && m.types.contains_key(&x[1]) {
            type_of.insert(x[2], x[1]);
        }
    }

    let old_ins = std::mem::take(&mut m.ins);
    let mut out = Vec::with_capacity(old_ins.len() + 8);
    let mut changed = false;

    for sp in old_ins {
        let x = m.span_words(sp);
        let op = x[0] & 0xffff;
        if op == OP_IMAGE_FETCH && x.len() >= 6 && (x[5] & 0x10) != 0 {
            let mask = x[5];
            let mut off_idx = 6usize;
            if (mask & 0x01) != 0 {
                off_idx += 1;
            }
            if (mask & 0x02) != 0 {
                off_idx += 1;
            }
            if (mask & 0x04) != 0 {
                off_idx += 2;
            }
            if (mask & 0x08) != 0 {
                off_idx += 1;
            }
            let x_owned = x.to_vec();
            let offset_id = x_owned[off_idx];
            let coord_id = x_owned[4];
            let coord_type = type_of
                .get(&coord_id)
                .or_else(|| type_of.get(&offset_id))
                .copied()
                .unwrap_or(0);
            let new_coord = m.new_id();
            out.push(m.push_words(&[
                op_word(5, OP_IADD),
                coord_type,
                new_coord,
                coord_id,
                offset_id,
            ]));

            let new_mask = mask & !0x10;
            let mut new_x = Vec::with_capacity(x_owned.len());
            new_x.extend_from_slice(&x_owned[..4]);
            new_x.push(new_coord);
            if new_mask != 0 {
                new_x.push(new_mask);
                let mut cur = 6usize;
                for &(bit, cnt) in &IMAGE_OPERAND_WORDS {
                    if (mask & bit) != 0 {
                        if bit != 0x10 {
                            new_x.extend_from_slice(&x_owned[cur..cur + cnt]);
                        }
                        cur += cnt;
                    }
                }
            }
            new_x[0] = op_word(new_x.len(), op);
            out.push(m.push_words(&new_x));
            changed = true;
            continue;
        }
        out.push(sp);
    }

    m.ins = out;
    if changed {
        m.reindex();
    }
    let sample_changed = lower_sample_offsets(m)?;
    Ok(sample_changed || changed)
}

/// Lower non-constant `Offset` operands on `OpImageSample{,Dref}{Implicit,Explicit}Lod` into
/// fractional texel coordinate shifts (`coord += float(offset) / float(level_size)`).
pub fn lower_sample_offsets(m: &mut SpvModule) -> SpvResult<bool> {
    let mask_idx_of = |op: u32| -> Option<usize> {
        match op {
            OP_IMAGE_SAMPLE_IMPL | OP_IMAGE_SAMPLE_EXPL => Some(5),
            OP_IMAGE_SAMPLE_DREF_IMPL | OP_IMAGE_SAMPLE_DREF_EXPL => Some(6),
            _ => None,
        }
    };

    let find_todo = |m: &SpvModule| -> Vec<usize> {
        m.ins
            .iter()
            .enumerate()
            .filter_map(|(k, &sp)| {
                let x = m.span_words(sp);
                let mi = mask_idx_of(x[0] & 0xffff)?;
                (x.len() > mi && (x[mi] & 0x10) != 0).then_some(k)
            })
            .collect()
    };

    if find_todo(m).is_empty() {
        return Ok(false);
    }

    let glsl = ensure_glsl(m)?;
    if !m.caps.contains(&CAP_IMAGE_QUERY) {
        let at = m
            .ins
            .iter()
            .rposition(|&sp| (m.words[sp.off as usize] & 0xffff) == OP_CAPABILITY)
            .unwrap_or(0);
        let sp = m.push_words(&[op_word(2, OP_CAPABILITY), CAP_IMAGE_QUERY]);
        m.ins.insert(at + 1, sp);
        m.caps.push(CAP_IMAGE_QUERY);
    }

    let f32_ty = m.add_type(OP_TYPE_FLOAT, &[32]);
    let i32_ty = m.add_type(OP_TYPE_INT, &[32, 1]);
    let v2f = m.add_type(OP_TYPE_VECTOR, &[f32_ty, 2]);
    let v2i = m.add_type(OP_TYPE_VECTOR, &[i32_ty, 2]);
    let v3i = m.add_type(OP_TYPE_VECTOR, &[i32_ty, 3]);
    let v4i = m.add_type(OP_TYPE_VECTOR, &[i32_ty, 4]);
    let ivec = |q: u32| -> u32 {
        match q {
            1 => i32_ty,
            2 => v2i,
            3 => v3i,
            _ => v4i,
        }
    };
    let c0 = m.add_const(i32_ty, 0);
    let c1 = m.add_const(i32_ty, 1);

    let mut type_of: FxHashMap<u32, u32> = FxHashMap::default();
    for &sp in &m.ins {
        let x = m.span_words(sp);
        if x.len() >= 3 && m.types.contains_key(&x[1]) {
            type_of.insert(x[2], x[1]);
        }
    }

    let todo = find_todo(m);
    let mut lowered: FxHashMap<usize, Vec<InsSpan>> = FxHashMap::default();

    for k in todo {
        let x = m.ins_words(k).to_vec();
        let op = x[0] & 0xffff;
        let Some(mi) = mask_idx_of(op) else {
            continue;
        };
        let mask = x[mi];
        let (si, coord) = (x[3], x[4]);
        let si_ty = type_of[&si];
        let img_t = m.type_words(si_ty).map(|tw| tw[2]).unwrap_or(0);
        let (dim, arrayed) = match m.type_words(img_t) {
            Some(it) if it.len() >= 6 => (it[3], it[5]),
            _ => continue,
        };
        let n = match dim {
            0 => 1u32,
            1 => 2,
            2 => 3,
            _ => continue,
        };

        let mut pos_map: FxHashMap<u32, usize> = FxHashMap::default();
        let mut cur = mi + 1;
        for &(bit, cnt) in &IMAGE_OPERAND_WORDS {
            if (mask & bit) != 0 {
                pos_map.insert(bit, cur);
                cur += cnt;
            }
        }

        let mut pre: Vec<InsSpan> = Vec::new();
        let em = |m: &mut SpvModule, pre: &mut Vec<InsSpan>, o: u32, ty: u32, ops: &[u32]| -> u32 {
            let r = m.new_id();
            let mut inst = Vec::with_capacity(3 + ops.len());
            inst.push(op_word(3 + ops.len(), o));
            inst.push(ty);
            inst.push(r);
            inst.extend_from_slice(ops);
            pre.push(m.push_words(&inst));
            r
        };

        let img = em(m, &mut pre, OP_IMAGE, img_t, &[si]);
        let lv = if let Some(&p) = pos_map.get(&0x02) {
            Some(x[p])
        } else if pos_map.contains_key(&0x04) {
            None
        } else {
            let qlod = em(m, &mut pre, OP_IMAGE_QUERY_LOD, v2f, &[si, coord]);
            let mut l = em(m, &mut pre, OP_COMPOSITE_EXTRACT, f32_ty, &[qlod, 0]);
            if let Some(&p) = pos_map.get(&0x01) {
                l = em(m, &mut pre, OP_FADD, f32_ty, &[l, x[p]]);
            }
            Some(l)
        };
        let level = match lv {
            None => c0,
            Some(lv_id) => {
                let qlev = em(m, &mut pre, OP_IMAGE_QUERY_LEVELS, i32_ty, &[img]);
                let top = em(m, &mut pre, OP_ISUB, i32_ty, &[qlev, c1]);
                let rnd = em(m, &mut pre, OP_EXT_INST, f32_ty, &[glsl, GLSL_ROUND, lv_id]);
                let f2s = em(m, &mut pre, OP_CONVERT_F_TO_S, i32_ty, &[rnd]);
                em(
                    m,
                    &mut pre,
                    OP_EXT_INST,
                    i32_ty,
                    &[glsl, GLSL_SCLAMP, f2s, c0, top],
                )
            }
        };

        let nq = n + arrayed;
        let size = em(
            m,
            &mut pre,
            OP_IMAGE_QUERY_SIZE_LOD,
            ivec(nq),
            &[img, level],
        );
        let off = x[pos_map[&0x10]];
        let ct = type_of[&coord];
        let nc = if m.op(ct) == Some(OP_TYPE_VECTOR) {
            m.type_words(ct)
                .and_then(|tw| tw.get(3).copied())
                .unwrap_or(1)
        } else {
            1
        };

        let mut comps: Vec<u32> = if nc > 1 {
            (0..nc)
                .map(|c| em(m, &mut pre, OP_COMPOSITE_EXTRACT, f32_ty, &[coord, c]))
                .collect()
        } else {
            vec![coord]
        };

        for c in 0..n {
            let sc = if nq == 1 {
                size
            } else {
                em(m, &mut pre, OP_COMPOSITE_EXTRACT, i32_ty, &[size, c])
            };
            let oc = if n == 1 {
                off
            } else {
                em(m, &mut pre, OP_COMPOSITE_EXTRACT, i32_ty, &[off, c])
            };
            let foc = em(m, &mut pre, OP_CONVERT_S_TO_F, f32_ty, &[oc]);
            let fsc = em(m, &mut pre, OP_CONVERT_S_TO_F, f32_ty, &[sc]);
            let div = em(m, &mut pre, OP_FDIV, f32_ty, &[foc, fsc]);
            comps[c as usize] = em(m, &mut pre, OP_FADD, f32_ty, &[comps[c as usize], div]);
        }

        let nco = if nc == 1 {
            comps[0]
        } else {
            em(m, &mut pre, OP_COMPOSITE_CONSTRUCT, ct, &comps)
        };

        let nm = mask & !0x10;
        let mut y = Vec::with_capacity(x.len());
        y.extend_from_slice(&x[..4]);
        y.push(nco);
        y.extend_from_slice(&x[5..mi]);
        if nm != 0 {
            y.push(nm);
            for &(bit, cnt) in &IMAGE_OPERAND_WORDS {
                if (mask & bit) != 0 && bit != 0x10 {
                    let p = pos_map[&bit];
                    y.extend_from_slice(&x[p..p + cnt]);
                }
            }
        }
        y[0] = op_word(y.len(), op);
        pre.push(m.push_words(&y));
        lowered.insert(k, pre);
    }

    if lowered.is_empty() {
        return Ok(false);
    }

    let old_ins = std::mem::take(&mut m.ins);
    let mut out = Vec::with_capacity(old_ins.len() + lowered.len() * 12);
    for (k, sp) in old_ins.into_iter().enumerate() {
        if let Some(repl) = lowered.remove(&k) {
            out.extend(repl);
        } else {
            out.push(sp);
        }
    }
    m.ins = out;
    m.reindex();
    Ok(true)
}
