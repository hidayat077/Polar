//! Stage I/O, depth/alpha specialization constants, tessellation mode, viewport privates,
//! mesh per-primitive inputs, dual-source blending, integer output retyping, and TF capture.

use std::collections::BTreeSet;

use crate::ir::{FxHashMap, FxHashSet};

use crate::consts::*;
use crate::error::{SpvError, SpvResult};
use crate::ir::{lit_string, op_word, spv_str_eq, string_at, OrderedMap, SpvModule};
use crate::passes::{ensure_glsl, first_block_insert_point, input_builtin, maybe_ids, vec4_const};
use crate::reflect::{builtin_var, io};

/// Transform feedback stream specification matching `dmsh_build.py::tf_layout`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TfStream {
    pub stride: u32,
    /// Ordered `(location, component_count)` pairs to capture.
    pub outputs: Vec<(u32, u32)>,
}

/// Initialize vertex `vec4<f32>` outputs to `(0, 0, 0, 1)` and add missing `extra_locations`.
/// Returns sorted list of added locations.
pub fn init_outputs(m: &mut SpvModule, extra_locations: &[u32]) -> SpvResult<Vec<u32>> {
    let mut outs = io(m, SC_OUTPUT);
    let Some(f32_ty) = m.find_type(OP_TYPE_FLOAT, &[32]) else {
        return Ok(Vec::new());
    };
    let one = vec4_const(m, f32_ty, [0.0, 0.0, 0.0, 1.0]);
    let Some(vt) = m.find_type(OP_TYPE_VECTOR, &[f32_ty, 4]) else {
        return Ok(Vec::new());
    };

    let want_extra: BTreeSet<u32> = extra_locations
        .iter()
        .copied()
        .filter(|loc| !outs.contains_key(loc))
        .collect();
    let mut added = Vec::with_capacity(want_extra.len());
    for loc in want_extra {
        let ptr = m.add_type(OP_TYPE_POINTER, &[SC_OUTPUT, vt]);
        let v = m.new_id();
        m.insert_decl(&[op_word(4, OP_VARIABLE), ptr, v, SC_OUTPUT]);
        m.vars.insert(v, (ptr, SC_OUTPUT));

        let at = m
            .ins
            .iter()
            .position(|&sp| (m.words[sp.off as usize] & 0xffff) == OP_DECORATE)
            .ok_or_else(|| SpvError::InvalidShape("module has no OpDecorate".to_owned()))?;
        let dec = m.push_words(&[op_word(4, OP_DECORATE), v, DEC_LOCATION, loc]);
        m.ins.insert(at, dec);
        let mut d = OrderedMap::new();
        d.insert(DEC_LOCATION, vec![loc]);
        m.decos.insert(v, d);

        let name = lit_string(&format!("dm_pad{loc}"));
        let mut nm_inst = Vec::with_capacity(2 + name.len());
        nm_inst.push(op_word(2 + name.len(), OP_NAME));
        nm_inst.push(v);
        nm_inst.extend_from_slice(&name);
        let nm_span = m.push_words(&nm_inst);
        m.ins.insert(at, nm_span);

        m.append_entry_interface(&[v])?;
        outs.insert(loc, (v, vt));
        added.push(loc);
    }

    let fid = m.entry_function()?;
    let k = first_block_insert_point(m, fid)?;
    let mut stores = Vec::new();
    for (&_loc, &(v, t)) in &outs {
        if t == vt {
            stores.push(m.push_words(&[op_word(3, OP_STORE), v, one]));
        }
    }
    m.ins.splice(k..k, stores);
    Ok(added)
}

/// Add GL depth convention (`z' = fma(z, 0.5, w * 0.5)`) gated by boolean `SpecId(spec_id)`.
pub fn gl_depth(m: &mut SpvModule, spec_id: u32) -> SpvResult<bool> {
    let Some((pos, member)) = builtin_var(m, SC_OUTPUT, BUILTIN_POSITION) else {
        return Ok(false);
    };
    let f32_ty = m
        .find_type(OP_TYPE_FLOAT, &[32])
        .ok_or_else(|| SpvError::InvalidShape("gl_depth: missing f32 type".to_owned()))?;
    let vt = m
        .find_type(OP_TYPE_VECTOR, &[f32_ty, 4])
        .ok_or_else(|| SpvError::InvalidShape("gl_depth: missing vec4<f32> type".to_owned()))?;
    let pvec = m.add_type(OP_TYPE_POINTER, &[SC_OUTPUT, vt]);
    let half = m.add_const(f32_ty, 0x3f00_0000);
    let i32_ty = m
        .find_type(OP_TYPE_INT, &[32, 1])
        .unwrap_or_else(|| m.add_type(OP_TYPE_INT, &[32, 1]));
    let midx = member.map(|idx| m.add_const(i32_ty, idx));
    let glsl = ensure_glsl(m)?;
    let boolean = m.add_type(OP_TYPE_BOOL, &[]);
    let spec = m.new_id();
    m.insert_decl(&[op_word(3, OP_SPEC_CONSTANT_FALSE), boolean, spec]);

    let dec_at = m
        .ins
        .iter()
        .position(|&sp| (m.words[sp.off as usize] & 0xffff) == OP_DECORATE)
        .ok_or_else(|| SpvError::InvalidShape("module has no OpDecorate".to_owned()))?;
    let dec_span = m.push_words(&[op_word(4, OP_DECORATE), spec, DEC_SPEC_ID, spec_id]);
    m.ins.insert(dec_at, dec_span);
    let mut d = OrderedMap::new();
    d.insert(DEC_SPEC_ID, vec![spec_id]);
    m.decos.insert(spec, d);

    let name = lit_string("dm_gl_depth");
    let nm_at = m
        .ins
        .iter()
        .position(|&sp| matches!(m.words[sp.off as usize] & 0xffff, OP_NAME | OP_DECORATE))
        .unwrap_or(0);
    let mut nm_inst = Vec::with_capacity(2 + name.len());
    nm_inst.push(op_word(2 + name.len(), OP_NAME));
    nm_inst.push(spec);
    nm_inst.extend_from_slice(&name);
    let nm_span = m.push_words(&nm_inst);
    m.ins.insert(nm_at, nm_span);

    let fid = m.entry_function()?;
    let (a, e) = m.function_range(fid)?;
    let is_gs = m.model() == Some("gs");
    let old_ins = std::mem::take(&mut m.ins);
    let mut out = Vec::with_capacity(old_ins.len() + 16);
    let mut n = 0usize;

    for (k, span) in old_ins.into_iter().enumerate() {
        let op = m.words[span.off as usize] & 0xffff;
        let is_stop = if is_gs {
            op == OP_EMIT_VERTEX || op == OP_EMIT_STREAM_VERTEX
        } else {
            op == OP_RETURN || op == OP_RETURN_VALUE
        };
        if a < k && k < e && is_stop {
            let p = if let Some(mi) = midx {
                let id = m.new_id();
                out.push(m.push_words(&[op_word(5, OP_ACCESS_CHAIN), pvec, id, pos, mi]));
                id
            } else {
                pos
            };
            let v = m.new_id();
            let z = m.new_id();
            let w = m.new_id();
            let wh = m.new_id();
            let z2 = m.new_id();
            let z3 = m.new_id();
            let v2 = m.new_id();
            out.push(m.push_words(&[op_word(4, OP_LOAD), vt, v, p]));
            out.push(m.push_words(&[op_word(5, OP_COMPOSITE_EXTRACT), f32_ty, z, v, 2]));
            out.push(m.push_words(&[op_word(5, OP_COMPOSITE_EXTRACT), f32_ty, w, v, 3]));
            out.push(m.push_words(&[op_word(5, OP_FMUL), f32_ty, wh, w, half]));
            out.push(m.push_words(&[
                op_word(8, OP_EXT_INST),
                f32_ty,
                z2,
                glsl,
                GLSL_FMA,
                z,
                half,
                wh,
            ]));
            out.push(m.push_words(&[op_word(6, OP_SELECT), f32_ty, z3, spec, z2, z]));
            out.push(m.push_words(&[op_word(6, OP_COMPOSITE_INSERT), vt, v2, z3, v, 2]));
            out.push(m.push_words(&[op_word(3, OP_STORE), p, v2]));
            n += 1;
        }
        out.push(span);
    }
    m.ins = out;
    Ok(n > 0)
}

/// Rewrite a TES module's `OpExecutionMode` domain, spacing, winding (inverted for UPPER_LEFT),
/// and optional `PointMode`. Returns `true` if modified.
pub fn tess_mode(
    m: &mut SpvModule,
    prim: &str,
    spacing: &str,
    cw: bool,
    point: bool,
) -> SpvResult<bool> {
    let want_prim = match prim {
        "triangles" => EM_TRIANGLES,
        "quads" => EM_QUADS,
        "isolines" => EM_ISOLINES,
        other => {
            return Err(SpvError::InvalidShape(format!(
                "unknown tess prim '{other}'"
            )))
        }
    };
    let want_spac = match spacing {
        "equal" => EM_SPACING_EQUAL,
        "fractional_even" => EM_SPACING_FRAC_EVEN,
        "fractional_odd" => EM_SPACING_FRAC_ODD,
        other => {
            return Err(SpvError::InvalidShape(format!(
                "unknown tess spacing '{other}'"
            )))
        }
    };
    let want_order = if cw { EM_ORDER_CCW } else { EM_ORDER_CW };
    let entry = m.entry_function()?;

    let mut changed = false;
    let mut has_point = false;
    let mut insert_at: Option<usize> = None;
    let old_ins = std::mem::take(&mut m.ins);
    let mut out = Vec::with_capacity(old_ins.len() + 1);

    for span in old_ins {
        let x = m.span_words(span);
        if (x[0] & 0xffff) == OP_EXECUTION_MODE && x.len() == 3 && x[1] == entry {
            let em = x[2];
            insert_at = Some(out.len() + 1);
            if matches!(em, EM_TRIANGLES | EM_QUADS | EM_ISOLINES) {
                if em != want_prim {
                    let ns = m.push_words(&[x[0], x[1], want_prim]);
                    out.push(ns);
                    changed = true;
                    continue;
                }
            } else if matches!(
                em,
                EM_SPACING_EQUAL | EM_SPACING_FRAC_EVEN | EM_SPACING_FRAC_ODD
            ) {
                if em != want_spac {
                    let ns = m.push_words(&[x[0], x[1], want_spac]);
                    out.push(ns);
                    changed = true;
                    continue;
                }
            } else if matches!(em, EM_ORDER_CW | EM_ORDER_CCW) {
                if em != want_order {
                    let ns = m.push_words(&[x[0], x[1], want_order]);
                    out.push(ns);
                    changed = true;
                    continue;
                }
            } else if em == EM_POINT_MODE {
                if !point {
                    changed = true;
                    continue;
                }
                has_point = true;
            }
        }
        out.push(span);
    }

    if point && !has_point {
        if let Some(at) = insert_at {
            let ns = m.push_words(&[op_word(3, OP_EXECUTION_MODE), entry, EM_POINT_MODE]);
            out.insert(at, ns);
            changed = true;
        }
    }
    m.ins = out;
    Ok(changed)
}

fn float_vec(m: &SpvModule, t: u32) -> Option<(u32, u32)> {
    let s = m.scalar_of(t);
    let sw = m.type_words(s)?;
    if (sw[0] & 0xffff) != OP_TYPE_FLOAT || sw.len() < 3 || sw[2] != 32 {
        return None;
    }
    let count = if m.op(t) == Some(OP_TYPE_VECTOR) {
        m.type_words(t)?.get(3).copied()?
    } else {
        1
    };
    Some((count, s))
}

/// Retype fragment outputs at `locs` from float/vec<float> to uint/vec<uint> with bitcasts on
/// stores and loads. Returns sorted list of retyped locations.
pub fn retype_outputs(m: &mut SpvModule, locs: &[u32]) -> SpvResult<Vec<u32>> {
    let outs = io(m, SC_OUTPUT);
    let u32_ty = m.add_type(OP_TYPE_INT, &[32, 0]);

    let sorted_locs: BTreeSet<u32> = locs.iter().copied().collect();
    let mut want: OrderedMap<u32, (u32, u32, u32)> = OrderedMap::new();
    for loc in sorted_locs {
        let Some(&(var, t)) = outs.get(&loc) else {
            continue;
        };
        if let Some((n, _)) = float_vec(m, t) {
            want.insert(var, (loc, t, n));
        }
    }
    if want.is_empty() {
        return Ok(Vec::new());
    }

    let utype = |m: &mut SpvModule, n: u32| -> u32 {
        if n == 1 {
            u32_ty
        } else {
            m.add_type(OP_TYPE_VECTOR, &[u32_ty, n])
        }
    };

    let want_vec: Vec<(u32, u32, u32, u32)> = want
        .iter()
        .map(|(&var, &(loc, t, n))| (var, loc, t, n))
        .collect();
    let mut newptr: FxHashMap<u32, u32> = FxHashMap::default();
    for &(var, _, _, n) in &want_vec {
        let ut = utype(m, n);
        newptr.insert(var, m.add_type(OP_TYPE_POINTER, &[SC_OUTPUT, ut]));
    }
    let mut ptr_of: FxHashMap<u32, (u32, u32)> = FxHashMap::default();
    for &(var, _, t, n) in &want_vec {
        let ut = utype(m, n);
        ptr_of.insert(var, (t, ut));
    }

    let mut chain_spans: Vec<(crate::ir::InsSpan, u32, u32, u32)> = Vec::new();
    for &span in &m.ins {
        let x = m.span_words(span);
        let op = x[0] & 0xffff;
        if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN)
            && x.len() >= 4
            && ptr_of.contains_key(&x[3])
        {
            let et = m.pointee(x[1])?.1;
            let Some((n, _)) = float_vec(m, et) else {
                return Err(SpvError::InvalidShape(
                    "colour output access chain to a non-float".to_owned(),
                ));
            };
            chain_spans.push((span, x[2], et, n));
        }
    }
    for (span, res_id, et, n) in chain_spans {
        let ut = utype(m, n);
        ptr_of.insert(res_id, (et, ut));
        let new_pt = m.add_type(OP_TYPE_POINTER, &[SC_OUTPUT, ut]);
        m.span_words_mut(span)[1] = new_pt;
    }

    let old_ins = std::mem::take(&mut m.ins);
    let mut out = Vec::with_capacity(old_ins.len() + 16);
    let mut in_fn = false;

    for span in old_ins {
        let x = m.span_words(span);
        let op = x[0] & 0xffff;
        if op == OP_FUNCTION {
            in_fn = true;
        } else if op == OP_FUNCTION_END {
            in_fn = false;
        }
        if op == OP_VARIABLE && x.len() >= 3 && want.contains_key(&x[2]) {
            continue;
        }
        if op == OP_STORE && x.len() >= 3 {
            if let Some(&(_, ut)) = ptr_of.get(&x[1]) {
                let (w1, w2) = (x[1], x[2]);
                let tail: Vec<u32> = x[3..].to_vec();
                let v = m.new_id();
                out.push(m.push_words(&[op_word(4, OP_BITCAST), ut, v, w2]));
                let mut st = Vec::with_capacity(3 + tail.len());
                st.push(op_word(3, OP_STORE));
                st.push(w1);
                st.push(v);
                st.extend_from_slice(&tail);
                out.push(m.push_words(&st));
                continue;
            }
        }
        if op == OP_LOAD && x.len() >= 4 {
            if let Some(&(_, ut)) = ptr_of.get(&x[3]) {
                let (w0, w1, w2) = (x[0], x[1], x[2]);
                let tail: Vec<u32> = x[3..].to_vec();
                let v = m.new_id();
                let mut ld = Vec::with_capacity(3 + tail.len());
                ld.push(w0);
                ld.push(ut);
                ld.push(v);
                ld.extend_from_slice(&tail);
                out.push(m.push_words(&ld));
                out.push(m.push_words(&[op_word(4, OP_BITCAST), w1, w2, v]));
                continue;
            }
        }
        if in_fn
            && !matches!(
                op,
                OP_STORE | OP_LOAD | OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN
            )
            && x.iter().any(|w| ptr_of.contains_key(w))
            && maybe_ids(x).iter().any(|w| ptr_of.contains_key(w))
        {
            return Err(SpvError::InvalidShape(format!(
                "colour output used by opcode {op}"
            )));
        }
        out.push(span);
    }

    m.ins = out;
    for &(var, _, _, _) in &want_vec {
        let p = newptr[&var];
        m.insert_decl(&[op_word(4, OP_VARIABLE), p, var, SC_OUTPUT]);
    }
    m.reindex();

    let mut done: Vec<u32> = want_vec.iter().map(|&(_, loc, _, _)| loc).collect();
    done.sort_unstable();
    Ok(done)
}

/// Decorate fragment inputs at `locs` with `PerPrimitiveEXT`, upgrading to SPIR-V 1.4 if needed.
pub fn per_primitive_inputs(m: &mut SpvModule, locs: &[u32]) -> SpvResult<Vec<u32>> {
    let ins_map = io(m, SC_INPUT);
    let done: Vec<u32> = locs
        .iter()
        .copied()
        .filter(|l| ins_map.contains_key(l))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if done.is_empty() {
        return Ok(Vec::new());
    }

    let at = m
        .ins
        .iter()
        .position(|&sp| (m.words[sp.off as usize] & 0xffff) == OP_DECORATE)
        .ok_or_else(|| SpvError::InvalidShape("module has no OpDecorate".to_owned()))?;
    for &l in &done {
        let vid = ins_map[&l].0;
        let sp = m.push_words(&[op_word(3, OP_DECORATE), vid, DEC_PER_PRIMITIVE]);
        m.ins.insert(at, sp);
    }

    if !m.caps.contains(&CAP_MESH_SHADING) {
        let k = m
            .ins
            .iter()
            .rposition(|&sp| (m.words[sp.off as usize] & 0xffff) == OP_CAPABILITY)
            .ok_or_else(|| SpvError::Malformed("module has no OpCapability".to_owned()))?;
        let sp = m.push_words(&[op_word(2, OP_CAPABILITY), CAP_MESH_SHADING]);
        m.ins.insert(k + 1, sp);
    }

    if !m.exts.iter().any(|e| e == "SPV_EXT_mesh_shader") {
        let k = m
            .ins
            .iter()
            .rposition(|&sp| {
                matches!(
                    m.words[sp.off as usize] & 0xffff,
                    OP_CAPABILITY | OP_EXTENSION
                )
            })
            .ok_or_else(|| {
                SpvError::Malformed("module has no OpCapability/OpExtension".to_owned())
            })?;
        let e = lit_string("SPV_EXT_mesh_shader");
        let mut inst = Vec::with_capacity(1 + e.len());
        inst.push(op_word(1 + e.len(), OP_EXTENSION));
        inst.extend_from_slice(&e);
        let sp = m.push_words(&inst);
        m.ins.insert(k + 1, sp);
    }

    if m.header[1] < 0x10400 {
        m.header[1] = 0x10400;
        let have: FxHashSet<u32> = m.interface().into_iter().collect();
        let glob: Vec<u32> = m
            .ins
            .iter()
            .filter_map(|&sp| {
                let x = m.span_words(sp);
                ((x[0] & 0xffff) == OP_VARIABLE
                    && x.len() >= 4
                    && x[3] != SC_FUNCTION
                    && !have.contains(&x[2]))
                .then(|| x[2])
            })
            .collect();
        m.append_entry_interface(&glob)?;
        m.reindex();
        buffer_block_to_storage(m)?;
    }

    m.reindex();
    Ok(done)
}

/// Convert SPIR-V 1.3 `Uniform` + `BufferBlock` storage buffers to SPIR-V 1.4 `StorageBuffer` + `Block`.
pub fn buffer_block_to_storage(m: &mut SpvModule) -> SpvResult<usize> {
    let blocks: FxHashSet<u32> = m
        .ins
        .iter()
        .filter_map(|&sp| {
            let x = m.span_words(sp);
            ((x[0] & 0xffff) == OP_DECORATE && x.len() >= 3 && x[2] == DEC_BUFFER_BLOCK)
                .then(|| x[1])
        })
        .collect();
    if blocks.is_empty() {
        return Ok(0);
    }

    let sb_ptr = |m: &mut SpvModule, uptr: u32| -> SpvResult<u32> {
        let uptr_span = *m
            .types
            .get(&uptr)
            .ok_or_else(|| SpvError::InvalidShape(format!("missing type %{uptr}")))?;
        let t = m.span_words(uptr_span)[3];
        if let Some(id) = m.find_type(OP_TYPE_POINTER, &[SC_STORAGE_BUFFER, t]) {
            return Ok(id);
        }
        let id = m.new_id();
        let sp = m.push_words(&[op_word(4, OP_TYPE_POINTER), id, SC_STORAGE_BUFFER, t]);
        let pos = m
            .ins
            .iter()
            .position(|&s| s == uptr_span)
            .ok_or_else(|| SpvError::Malformed(format!("pointer %{uptr} not in ins")))?;
        m.ins.insert(pos + 1, sp);
        m.types.insert(id, sp);
        Ok(id)
    };

    let elem_of = |m: &SpvModule, mut t: u32| -> u32 {
        while matches!(m.op(t), Some(OP_TYPE_ARRAY | OP_TYPE_RUNTIME_ARRAY)) {
            if let Some(tw) = m.type_words(t) {
                if tw.len() >= 3 {
                    t = tw[2];
                    continue;
                }
            }
            break;
        }
        t
    };

    // Preserve declaration order of `m.types` (exact Python `list(m.types.items())`).
    let type_items: Vec<(u32, crate::ir::InsSpan)> =
        m.types.iter().map(|(&k, &v)| (k, v)).collect();
    let mut ptrs: FxHashMap<u32, u32> = FxHashMap::default();
    for (id, sp) in type_items {
        let x = m.span_words(sp);
        if (x[0] & 0xffff) == OP_TYPE_POINTER
            && x.len() >= 4
            && x[2] == SC_UNIFORM
            && blocks.contains(&elem_of(m, x[3]))
        {
            let new_id = sb_ptr(m, id)?;
            ptrs.insert(id, new_id);
        }
    }

    let mut sb: FxHashSet<u32> = FxHashSet::default();
    let snapshot: Vec<crate::ir::InsSpan> = m.ins.clone();
    for sp in snapshot {
        let (op, w1, w2, w3, len) = {
            let x = m.span_words(sp);
            (
                x[0] & 0xffff,
                x.get(1).copied().unwrap_or(0),
                x.get(2).copied().unwrap_or(0),
                x.get(3).copied().unwrap_or(0),
                x.len(),
            )
        };
        if op == OP_DECORATE && len >= 3 && blocks.contains(&w1) && w2 == DEC_BUFFER_BLOCK {
            m.span_words_mut(sp)[2] = DEC_BLOCK;
        } else if op == OP_VARIABLE && len >= 4 && w3 == SC_UNIFORM {
            if let Some(&np) = ptrs.get(&w1) {
                let x = m.span_words_mut(sp);
                x[1] = np;
                x[3] = SC_STORAGE_BUFFER;
                sb.insert(w2);
            }
        } else if matches!(
            op,
            OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN | OP_PTR_ACCESS_CHAIN | OP_COPY_OBJECT
        ) && len >= 4
            && sb.contains(&w3)
        {
            let np = sb_ptr(m, w1)?;
            m.span_words_mut(sp)[1] = np;
            sb.insert(w2);
        }
    }

    m.reindex();
    Ok(blocks.len())
}

/// Move fragment output 1 to `Location 0, Index 1` for dual-source blending when outputs are `[0, 1]`.
pub fn dual_source(m: &mut SpvModule) -> bool {
    let outs = io(m, SC_OUTPUT);
    let locs: Vec<u32> = outs.keys().copied().collect();
    if locs != [0, 1] {
        return false;
    }
    let var = outs[&1].0;
    for k in 0..m.ins.len() {
        let sp = m.ins[k];
        let x = m.span_words(sp);
        if (x[0] & 0xffff) == OP_DECORATE && x.len() >= 4 && x[1] == var && x[2] == DEC_LOCATION {
            m.span_words_mut(sp)[3] = 0;
            let idx_dec = m.push_words(&[op_word(4, OP_DECORATE), var, DEC_INDEX, 1]);
            m.ins.insert(k + 1, idx_dec);
            break;
        }
    }
    m.reindex();
    true
}

/// Add NVN alpha test gated by uint specialization constant `SpecId(spec_id)`.
pub fn alpha_test(m: &mut SpvModule, spec_id: u32) -> SpvResult<bool> {
    let outs = io(m, SC_OUTPUT);
    let Some(&(c0, t)) = outs.get(&0) else {
        return Ok(false);
    };
    let Some((4, f32_ty)) = float_vec(m, t) else {
        return Ok(false);
    };
    let sb = m.vars.iter().find_map(|(&v, &(_, sc))| {
        (sc == SC_UNIFORM && m.names.get(&v).map(String::as_str) == Some("support_buffer"))
            .then_some(v)
    });
    let Some(sb) = sb else {
        return Ok(false);
    };
    let sb_ptr = m.vars.get(&sb).map(|&(p, _)| p).unwrap_or(0);
    let st = m.pointee(sb_ptr)?.1;
    if m.op(st) != Some(OP_TYPE_STRUCT) {
        return Ok(false);
    }
    let first_member_ty = m
        .type_words(st)
        .and_then(|tw| tw.get(2).copied())
        .unwrap_or(0);
    if m.int_type(first_member_ty) != Some((32, 0)) {
        return Ok(false);
    }
    let u32_ty = first_member_ty;
    let i32_ty = m
        .find_type(OP_TYPE_INT, &[32, 1])
        .unwrap_or_else(|| m.add_type(OP_TYPE_INT, &[32, 1]));
    let boolean = m.add_type(OP_TYPE_BOOL, &[]);
    let pu = m.add_type(OP_TYPE_POINTER, &[SC_UNIFORM, u32_ty]);
    let zero = m.add_const(i32_ty, 0);

    let mut fconst: FxHashMap<u32, u32> = FxHashMap::default();
    fconst.insert(1, m.add_const(u32_ty, 1));
    for &(fn_num, _) in &ALPHA_CMP {
        fconst.insert(fn_num, m.add_const(u32_ty, fn_num));
    }

    let spec = m.new_id();
    m.insert_decl(&[op_word(4, OP_SPEC_CONSTANT), u32_ty, spec, 0]);

    let t_const = m
        .ins
        .iter()
        .find_map(|&sp| {
            let x = m.span_words(sp);
            ((x[0] & 0xffff) == OP_CONSTANT_TRUE && x.len() >= 3 && x[1] == boolean).then(|| x[2])
        })
        .unwrap_or_else(|| {
            let id = m.new_id();
            m.insert_decl(&[op_word(3, OP_CONSTANT_TRUE), boolean, id]);
            id
        });
    let f_const = m
        .ins
        .iter()
        .find_map(|&sp| {
            let x = m.span_words(sp);
            ((x[0] & 0xffff) == OP_CONSTANT_FALSE && x.len() >= 3 && x[1] == boolean).then(|| x[2])
        })
        .unwrap_or_else(|| {
            let id = m.new_id();
            m.insert_decl(&[op_word(3, OP_CONSTANT_FALSE), boolean, id]);
            id
        });

    let dec_at = m
        .ins
        .iter()
        .position(|&sp| (m.words[sp.off as usize] & 0xffff) == OP_DECORATE)
        .ok_or_else(|| SpvError::InvalidShape("module has no OpDecorate".to_owned()))?;
    let dec_sp = m.push_words(&[op_word(4, OP_DECORATE), spec, DEC_SPEC_ID, spec_id]);
    m.ins.insert(dec_at, dec_sp);

    let name = lit_string("dm_alpha_func");
    let nm_at = m
        .ins
        .iter()
        .position(|&sp| matches!(m.words[sp.off as usize] & 0xffff, OP_NAME | OP_DECORATE))
        .unwrap_or(0);
    let mut nm_inst = Vec::with_capacity(2 + name.len());
    nm_inst.push(op_word(2 + name.len(), OP_NAME));
    nm_inst.push(spec);
    nm_inst.extend_from_slice(&name);
    let nm_sp = m.push_words(&nm_inst);
    m.ins.insert(nm_at, nm_sp);

    let fid = m.entry_function()?;
    let (a, e) = m.function_range(fid)?;
    let old_ins = std::mem::take(&mut m.ins);
    let mut out = Vec::with_capacity(old_ins.len() + 32);
    let mut n = 0usize;

    for (k, span) in old_ins.into_iter().enumerate() {
        let op = m.words[span.off as usize] & 0xffff;
        if a < k && k < e && op == OP_RETURN {
            let col = m.new_id();
            let al = m.new_id();
            let pw = m.new_id();
            let rw = m.new_id();
            let ref_id = m.new_id();
            out.push(m.push_words(&[op_word(4, OP_LOAD), t, col, c0]));
            out.push(m.push_words(&[op_word(5, OP_COMPOSITE_EXTRACT), f32_ty, al, col, 3]));
            out.push(m.push_words(&[op_word(5, OP_ACCESS_CHAIN), pu, pw, sb, zero]));
            out.push(m.push_words(&[op_word(4, OP_LOAD), u32_ty, rw, pw]));
            out.push(m.push_words(&[op_word(4, OP_BITCAST), f32_ty, ref_id, rw]));

            let mut res = t_const;
            // Exact ID allocation order matching Python: for fn in [1, 2, 3, 4, 5, 6, 7],
            // allocate (is_fn, cmp_, r2) even for fn == 1 where cmp_ is overwritten by f_const.
            let mut fns = Vec::with_capacity(7);
            fns.push((1u32, 0u32));
            fns.extend_from_slice(&ALPHA_CMP);
            for (fn_num, cmp_op) in fns {
                let is_fn = m.new_id();
                let mut cmp_ = m.new_id();
                let r2 = m.new_id();
                out.push(m.push_words(&[
                    op_word(5, OP_IEQUAL),
                    boolean,
                    is_fn,
                    spec,
                    fconst[&fn_num],
                ]));
                if fn_num == 1 {
                    cmp_ = f_const;
                } else {
                    out.push(m.push_words(&[op_word(5, cmp_op), boolean, cmp_, al, ref_id]));
                }
                out.push(m.push_words(&[op_word(6, OP_SELECT), boolean, r2, is_fn, cmp_, res]));
                res = r2;
            }
            let ok = m.new_id();
            let kill = m.new_id();
            out.push(m.push_words(&[op_word(3, OP_SELECTION_MERGE), ok, 0]));
            out.push(m.push_words(&[op_word(4, OP_BRANCH_CONDITIONAL), res, ok, kill]));
            out.push(m.push_words(&[op_word(2, OP_LABEL), kill]));
            out.push(m.push_words(&[op_word(1, OP_KILL)]));
            out.push(m.push_words(&[op_word(2, OP_LABEL), ok]));
            n += 1;
        }
        out.push(span);
    }

    m.ins = out;
    m.reindex();
    Ok(n > 0)
}

fn private_output_builtin(m: &mut SpvModule, builtin: u32, what: &str) -> SpvResult<bool> {
    let var = m.decos.iter().find_map(|(&v, d)| {
        (d.get(&DEC_BUILTIN)
            .is_some_and(|bv| bv.as_slice() == [builtin])
            && m.vars.get(&v).map(|&(_, sc)| sc) == Some(SC_OUTPUT))
        .then_some(v)
    });
    let Some(var) = var else {
        return Ok(false);
    };
    let ptr = m.vars.get(&var).map(|&(p, _)| p).unwrap_or(0);
    let t = m.pointee(ptr)?.1;
    let pptr = m.add_type(OP_TYPE_POINTER, &[SC_PRIVATE, t]);

    let mut chains = Vec::new();
    let mut in_fn = false;
    for &sp in &m.ins {
        let x = m.span_words(sp);
        let op = x[0] & 0xffff;
        in_fn = (in_fn || op == OP_FUNCTION) && op != OP_FUNCTION_END;
        if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN) && x.len() >= 4 && x[3] == var
        {
            if m.pointee(x[1])?.0 != SC_OUTPUT {
                return Err(SpvError::InvalidShape(format!(
                    "{what} access chain not in Output"
                )));
            }
            chains.push(sp);
        } else if in_fn && maybe_ids(x).contains(&var) && !matches!(op, OP_LOAD | OP_STORE) {
            return Err(SpvError::InvalidShape(format!(
                "{what} used by opcode {op}"
            )));
        }
    }

    let mut twins: FxHashMap<u32, u32> = FxHashMap::default();
    for sp in chains {
        let old_pt = m.span_words(sp)[1];
        let new_pt = if let Some(&tw) = twins.get(&old_pt) {
            tw
        } else {
            let pt_elem = m.pointee(old_pt)?.1;
            let tw = m.add_type(OP_TYPE_POINTER, &[SC_PRIVATE, pt_elem]);
            twins.insert(old_pt, tw);
            tw
        };
        m.span_words_mut(sp)[1] = new_pt;
    }

    let ver = m.header[1];
    let old_ins = std::mem::take(&mut m.ins);
    let mut keep = Vec::with_capacity(old_ins.len());
    for sp in old_ins {
        let x = m.span_words(sp);
        let op = x[0] & 0xffff;
        if op == OP_DECORATE && x.len() >= 2 && x[1] == var {
            continue;
        }
        if op == OP_VARIABLE && x.len() >= 3 && x[2] == var {
            continue;
        }
        if op == OP_ENTRY_POINT && ver < 0x10400 && x.len() > 3 {
            let (_, k) = string_at(x, 3);
            let mut ep = Vec::with_capacity(x.len());
            ep.extend_from_slice(&x[..k]);
            for &v in &x[k..] {
                if v != var {
                    ep.push(v);
                }
            }
            ep[0] = op_word(ep.len(), OP_ENTRY_POINT);
            keep.push(m.push_words(&ep));
            continue;
        }
        keep.push(sp);
    }
    m.ins = keep;
    m.insert_decl(&[op_word(4, OP_VARIABLE), pptr, var, SC_PRIVATE]);
    m.reindex();
    Ok(true)
}

/// Demote a geometry shader's `ViewportMaskNV` Output builtin to a `Private` variable and drop
/// `ShaderViewportMaskNV` / `SPV_NV_viewport_array2` if no longer referenced.
pub fn private_viewport_mask(m: &mut SpvModule) -> SpvResult<bool> {
    if !private_output_builtin(m, BUILTIN_VIEWPORT_MASK_NV, "viewport mask")? {
        return Ok(false);
    }
    let still_deco = m.decos.values().any(|d| {
        d.get(&DEC_BUILTIN)
            .is_some_and(|v| v.as_slice() == [BUILTIN_VIEWPORT_MASK_NV])
    });
    let still_member = m.ins.iter().any(|&sp| {
        let x = m.span_words(sp);
        (x[0] & 0xffff) == OP_MEMBER_DECORATE
            && x.len() >= 5
            && x[3] == DEC_BUILTIN
            && x[4] == BUILTIN_VIEWPORT_MASK_NV
    });
    if !still_deco && !still_member {
        let layer = m.caps.contains(&CAP_VIEWPORT_INDEX_LAYER);
        let old_ins = std::mem::take(&mut m.ins);
        m.ins = old_ins
            .into_iter()
            .filter(|&sp| {
                let x = m.span_words(sp);
                let op = x[0] & 0xffff;
                let drop_cap = op == OP_CAPABILITY && x.len() >= 2 && x[1] == CAP_VIEWPORT_MASK_NV;
                let drop_ext = op == OP_EXTENSION
                    && !layer
                    && x.len() >= 2
                    && spv_str_eq(&x[1..], "SPV_NV_viewport_array2");
                !(drop_cap || drop_ext)
            })
            .collect();
        m.reindex();
    }
    Ok(true)
}

/// Demote a geometry shader's `ViewportIndex` Output builtin to a `Private` variable.
pub fn private_viewport_index(m: &mut SpvModule) -> SpvResult<bool> {
    private_output_builtin(m, BUILTIN_VIEWPORT_INDEX, "viewport index")
}

/// Add transform feedback capture to a vertex shader (`DMSH_VK_MOD_TF`).
pub fn tf_capture(m: &mut SpvModule, tf: &[Option<TfStream>]) -> SpvResult<bool> {
    if m.model() != Some("vs") || !tf.iter().any(Option::is_some) {
        return Ok(false);
    }
    for ent in tf.iter().flatten() {
        if !ent.stride.is_multiple_of(4) || !(4..=1020).contains(&ent.stride) {
            return Ok(false);
        }
    }

    let u32_ty = m
        .find_type(OP_TYPE_INT, &[32, 0])
        .unwrap_or_else(|| m.add_type(OP_TYPE_INT, &[32, 0]));
    let _f32_ty = m.find_type(OP_TYPE_FLOAT, &[32]);
    let boolean = m.add_type(OP_TYPE_BOOL, &[]);
    let sb_u = m.add_type(OP_TYPE_POINTER, &[SC_STORAGE_BUFFER, u32_ty]);
    // Keep this exact call to match Python's ID allocation even though `in_u` is unused directly.
    let _in_u = m.add_type(OP_TYPE_POINTER, &[SC_INPUT, u32_ty]);
    let i32_ty = m.find_type(OP_TYPE_INT, &[32, 1]);
    let idx_t = i32_ty.unwrap_or(u32_ty);
    let vid_v = input_builtin(m, BUILTIN_VERTEX_INDEX, idx_t)?;
    let iid_v = input_builtin(m, BUILTIN_INSTANCE_INDEX, idx_t)?;

    let ctl_s = m.add_type(OP_TYPE_STRUCT, &[u32_ty; 12]);
    let ctl_p = m.add_type(OP_TYPE_POINTER, &[SC_STORAGE_BUFFER, ctl_s]);

    // Fresh runtime array, struct, and pointer (matches Python `m.new_id()` + `_insert_decl`).
    let ra = m.new_id();
    let ra_sp = m.insert_decl(&[op_word(3, OP_TYPE_RUNTIME_ARRAY), ra, u32_ty]);
    m.types.insert(ra, ra_sp);
    let buf_s = m.new_id();
    let buf_s_sp = m.insert_decl(&[op_word(3, OP_TYPE_STRUCT), buf_s, ra]);
    m.types.insert(buf_s, buf_s_sp);
    let buf_p = m.new_id();
    let buf_p_sp = m.insert_decl(&[op_word(4, OP_TYPE_POINTER), buf_p, SC_STORAGE_BUFFER, buf_s]);
    m.types.insert(buf_p, buf_p_sp);

    let mut dec: Vec<crate::ir::InsSpan> = Vec::new();
    let make_var =
        |m: &mut SpvModule, dec: &mut Vec<crate::ir::InsSpan>, ptr: u32, binding: u32| -> u32 {
            let v = m.new_id();
            m.insert_decl(&[op_word(4, OP_VARIABLE), ptr, v, SC_STORAGE_BUFFER]);
            dec.push(m.push_words(&[op_word(4, OP_DECORATE), v, DEC_SET, 0]));
            dec.push(m.push_words(&[op_word(4, OP_DECORATE), v, DEC_BINDING, binding]));
            v
        };

    let ctl = make_var(m, &mut dec, ctl_p, TF_BINDING_CTL);
    dec.push(m.push_words(&[op_word(3, OP_DECORATE), ctl_s, DEC_BLOCK]));
    for i in 0..12u32 {
        dec.push(m.push_words(&[op_word(5, OP_MEMBER_DECORATE), ctl_s, i, DEC_OFFSET, 4 * i]));
    }
    dec.push(m.push_words(&[op_word(4, OP_DECORATE), ra, DEC_ARRAY_STRIDE, 4]));
    dec.push(m.push_words(&[op_word(3, OP_DECORATE), buf_s, DEC_BLOCK]));
    dec.push(m.push_words(&[op_word(5, OP_MEMBER_DECORATE), buf_s, 0, DEC_OFFSET, 0]));

    let mut bufs: Vec<(usize, u32)> = Vec::new();
    for (b, ent) in tf.iter().enumerate() {
        if ent.is_some() {
            let bv = make_var(m, &mut dec, buf_p, TF_BINDING_BUF + b as u32);
            bufs.push((b, bv));
        }
    }

    let at = m
        .ins
        .iter()
        .position(|&sp| (m.words[sp.off as usize] & 0xffff) == OP_DECORATE)
        .ok_or_else(|| SpvError::InvalidShape("module has no OpDecorate".to_owned()))?;
    m.ins.splice(at..at, dec);

    if m.header[1] >= 0x10400 {
        let mut extra = Vec::with_capacity(1 + bufs.len());
        extra.push(ctl);
        for &(_, bv) in &bufs {
            extra.push(bv);
        }
        m.append_entry_interface(&extra)?;
    }
    m.reindex();

    let outs = io(m, SC_OUTPUT);
    let mut tf_words = BTreeSet::new();
    for ent in tf.iter().flatten() {
        let total: u32 = ent.outputs.iter().map(|&(_, comps)| comps).sum();
        for w in 0..total {
            tf_words.insert(w);
        }
    }
    // Pre-declare constants in exact Python order.
    for v in 0..13u32 {
        m.add_const(u32_ty, v);
    }
    m.add_const(u32_ty, 2);
    m.add_const(u32_ty, 0x3f80_0000);
    for &w in &tf_words {
        m.add_const(u32_ty, w);
    }
    for ent in tf.iter().flatten() {
        m.add_const(u32_ty, ent.stride / 4);
    }

    let fid = m.entry_function()?;
    let (a, e) = m.function_range(fid)?;
    let old_ins = std::mem::take(&mut m.ins);
    let mut out = Vec::with_capacity(old_ins.len() + 64);
    let mut n = 0usize;

    let bufs_map: FxHashMap<usize, u32> = bufs.into_iter().collect();

    for (k, span) in old_ins.into_iter().enumerate() {
        let op = m.words[span.off as usize] & 0xffff;
        if a < k && k < e && op == OP_RETURN {
            let ld = |m: &mut SpvModule, out: &mut Vec<crate::ir::InsSpan>, index: u32| -> u32 {
                let p = m.new_id();
                let v = m.new_id();
                let ci = m.add_const(u32_ty, index);
                out.push(m.push_words(&[op_word(5, OP_ACCESS_CHAIN), sb_u, p, ctl, ci]));
                out.push(m.push_words(&[op_word(4, OP_LOAD), u32_ty, v, p]));
                v
            };
            let emit_op = |m: &mut SpvModule,
                           out: &mut Vec<crate::ir::InsSpan>,
                           code: u32,
                           ty: u32,
                           ops: &[u32]|
             -> u32 {
                let r = m.new_id();
                let mut inst = Vec::with_capacity(3 + ops.len());
                inst.push(op_word(3 + ops.len(), code));
                inst.push(ty);
                inst.push(r);
                inst.extend_from_slice(ops);
                out.push(m.push_words(&inst));
                r
            };

            let lv = m.new_id();
            let li = m.new_id();
            out.push(m.push_words(&[op_word(4, OP_LOAD), idx_t, lv, vid_v]));
            out.push(m.push_words(&[op_word(4, OP_LOAD), idx_t, li, iid_v]));
            let vid = if idx_t == u32_ty {
                lv
            } else {
                emit_op(m, &mut out, OP_BITCAST, u32_ty, &[lv])
            };
            let iid = if idx_t == u32_ty {
                li
            } else {
                emit_op(m, &mut out, OP_BITCAST, u32_ty, &[li])
            };
            let first = ld(m, &mut out, 8);
            let count = ld(m, &mut out, 9);
            let base = ld(m, &mut out, 10);
            let limit = ld(m, &mut out, 4);

            // Evaluate left-to-right matching Python:
            // IAdd(IMul(ISub(iid, base), count), ISub(vid, first))
            let t1 = emit_op(m, &mut out, OP_ISUB, u32_ty, &[iid, base]);
            let t2 = emit_op(m, &mut out, OP_IMUL, u32_ty, &[t1, count]);
            let t3 = emit_op(m, &mut out, OP_ISUB, u32_ty, &[vid, first]);
            let linear = emit_op(m, &mut out, OP_IADD, u32_ty, &[t2, t3]);

            let ok = emit_op(m, &mut out, OP_ULESS_THAN, boolean, &[linear, limit]);
            let go = m.new_id();
            let done = m.new_id();
            out.push(m.push_words(&[op_word(3, OP_SELECTION_MERGE), done, 0]));
            out.push(m.push_words(&[op_word(4, OP_BRANCH_CONDITIONAL), ok, go, done]));
            out.push(m.push_words(&[op_word(2, OP_LABEL), go]));

            let c0 = m.add_const(u32_ty, 0);
            let c2 = m.add_const(u32_ty, 2);
            let c_one_f = m.add_const(u32_ty, 0x3f80_0000);

            for (b, ent_opt) in tf.iter().enumerate() {
                let Some(ent) = ent_opt else {
                    continue;
                };
                let ld_b = ld(m, &mut out, b as u32);
                let base_w = emit_op(m, &mut out, OP_SHR_LOGICAL, u32_ty, &[ld_b, c2]);
                let c_stride = m.add_const(u32_ty, ent.stride / 4);
                let mul_s = emit_op(m, &mut out, OP_IMUL, u32_ty, &[linear, c_stride]);
                let rec = emit_op(m, &mut out, OP_IADD, u32_ty, &[base_w, mul_s]);

                let mut w = 0u32;
                let buf_var = bufs_map[&b];
                for &(loc, comps) in &ent.outputs {
                    let vals = if let Some(&(ov_var, ov_ty)) = outs.get(&loc) {
                        let val = m.new_id();
                        out.push(m.push_words(&[op_word(4, OP_LOAD), ov_ty, val, ov_var]));
                        Some((val, ov_ty))
                    } else {
                        None
                    };
                    for i in 0..comps {
                        let word = if let Some((val, vty)) = vals {
                            let is_vec_in_bounds = m.op(vty) == Some(OP_TYPE_VECTOR)
                                && m.type_words(vty)
                                    .and_then(|tw| tw.get(3).copied())
                                    .is_some_and(|ncomp| i < ncomp);
                            if is_vec_in_bounds {
                                let sc_ty = m.scalar_of(vty);
                                let comp =
                                    emit_op(m, &mut out, OP_COMPOSITE_EXTRACT, sc_ty, &[val, i]);
                                if sc_ty == u32_ty {
                                    comp
                                } else {
                                    emit_op(m, &mut out, OP_BITCAST, u32_ty, &[comp])
                                }
                            } else if i == 3 {
                                c_one_f
                            } else {
                                c0
                            }
                        } else if i == 3 {
                            c_one_f
                        } else {
                            c0
                        };
                        // Exact Python order: `p = m.new_id()` BEFORE `op(128, u32, rec, c(w + i))`!
                        let p = m.new_id();
                        let c_wi = m.add_const(u32_ty, w + i);
                        let idx_w = emit_op(m, &mut out, OP_IADD, u32_ty, &[rec, c_wi]);
                        out.push(m.push_words(&[
                            op_word(6, OP_ACCESS_CHAIN),
                            sb_u,
                            p,
                            buf_var,
                            c0,
                            idx_w,
                        ]));
                        out.push(m.push_words(&[op_word(3, OP_STORE), p, word]));
                    }
                    w += comps;
                }
            }
            out.push(m.push_words(&[op_word(2, OP_BRANCH), done]));
            out.push(m.push_words(&[op_word(2, OP_LABEL), done]));
            n += 1;
        }
        out.push(span);
    }

    m.ins = out;
    m.reindex();
    Ok(n > 0)
}
