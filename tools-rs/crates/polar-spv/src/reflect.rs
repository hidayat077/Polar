//! SPIR-V reflection queries matching `dm/gfx/tools/vk_android_spv.py` and `vk_android_build.py`.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::ir::{FxHashMap, FxHashSet};

use serde::Serialize;

use crate::consts::*;
use crate::error::{SpvError, SpvResult};
use crate::ir::{OrderedMap, SpvModule};

/// Image dimension and sampled-type metadata for a descriptor resource.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImageDimInfo {
    pub dim: u32,
    pub depth: bool,
    pub array: bool,
    pub ms: bool,
    /// `(width, signed)` for integer sampled types, or `None` for float.
    #[serde(rename = "type")]
    pub int_type: Option<(u32, u32)>,
}

/// Reflected descriptor resource matching `Module.resources()`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResourceInfo {
    pub id: u32,
    pub name: String,
    pub set: u32,
    pub binding: u32,
    pub desc: u32,
    pub count: u32,
    pub dim: Option<ImageDimInfo>,
}

/// Descriptor variables in declaration order -> `Vec<ResourceInfo>`.
pub fn resources(m: &SpvModule) -> SpvResult<Vec<ResourceInfo>> {
    let mut out = Vec::new();
    for (&vid, &(ptr, sc)) in m.vars.iter() {
        let Some(d) = m.decos.get(&vid) else {
            continue;
        };
        let Some(binding_vals) = d.get(&DEC_BINDING) else {
            continue;
        };
        let binding = binding_vals.first().copied().unwrap_or(0);
        let set = d
            .get(&DEC_SET)
            .and_then(|v| v.first().copied())
            .unwrap_or(0);
        let (_, t) = m.pointee(ptr)?;
        let (elem, count) = m.strip_arrays(t);
        let name = m.names.get(&vid).cloned().unwrap_or_default();
        let eop = m.op(elem);

        let (desc, dim) = if sc == SC_UNIFORM && eop == Some(OP_TYPE_STRUCT) {
            let is_buf_block = m
                .decos
                .get(&elem)
                .is_some_and(|ed| ed.contains_key(&DEC_BUFFER_BLOCK));
            (
                if is_buf_block {
                    VK_STORAGE_BUFFER
                } else {
                    VK_UNIFORM_BUFFER
                },
                None,
            )
        } else if sc == SC_STORAGE_BUFFER {
            (VK_STORAGE_BUFFER, None)
        } else if sc == SC_UNIFORM_CONSTANT {
            if eop == Some(OP_TYPE_SAMPLER) {
                (VK_SAMPLER, None)
            } else {
                let img = if eop == Some(OP_TYPE_SAMPLED_IMAGE) {
                    let tw = m.type_words(elem).ok_or_else(|| {
                        SpvError::InvalidShape(format!("resource {name}: missing sampled image"))
                    })?;
                    if tw.len() < 3 {
                        return Err(SpvError::Malformed("truncated OpTypeSampledImage".into()));
                    }
                    tw[2]
                } else {
                    elem
                };
                if m.op(img) != Some(OP_TYPE_IMAGE) {
                    return Err(SpvError::InvalidShape(format!(
                        "resource {name}: type {} is not an image, sampler or block",
                        eop.map_or_else(|| "None".to_owned(), |v| v.to_string())
                    )));
                }
                let iw = m.type_words(img).ok_or_else(|| {
                    SpvError::InvalidShape(format!("resource {name}: missing image type"))
                })?;
                if iw.len() < 8 {
                    return Err(SpvError::Malformed("truncated OpTypeImage".into()));
                }
                let sampled_t = iw[2];
                let dim_v = iw[3];
                let depth = iw[4];
                let arrayed = iw[5];
                let ms = iw[6];
                let sampled = iw[7];
                let dim_info = ImageDimInfo {
                    dim: dim_v,
                    depth: depth == 1,
                    array: arrayed != 0,
                    ms: ms != 0,
                    int_type: m.int_type(sampled_t),
                };
                let d_ty = if eop == Some(OP_TYPE_SAMPLED_IMAGE) {
                    VK_COMBINED
                } else if sampled == 2 {
                    if dim_v == DIM_BUFFER {
                        VK_STORAGE_TEXEL
                    } else {
                        VK_STORAGE_IMAGE
                    }
                } else if dim_v == DIM_BUFFER {
                    VK_UNIFORM_TEXEL
                } else {
                    VK_SAMPLED_IMAGE
                };
                (d_ty, Some(dim_info))
            }
        } else {
            return Err(SpvError::InvalidShape(format!(
                "resource {name}: storage class {sc}"
            )));
        };

        out.push(ResourceInfo {
            id: vid,
            name,
            set,
            binding,
            desc,
            count,
            dim,
        });
    }
    Ok(out)
}

/// Location-decorated Input or Output variables of the entry point -> `{location: (var_id, value_type)}`.
pub fn io(m: &SpvModule, sc: u32) -> BTreeMap<u32, (u32, u32)> {
    let mut out = BTreeMap::new();
    for vid in m.interface() {
        let Some(&(ptr, c)) = m.vars.get(&vid) else {
            continue;
        };
        if c != sc {
            continue;
        }
        let Some(d) = m.decos.get(&vid) else {
            continue;
        };
        if let Some(loc_vals) = d.get(&DEC_LOCATION) {
            if let (Some(&loc), Ok((_, val_ty))) = (loc_vals.first(), m.pointee(ptr)) {
                out.insert(loc, (vid, val_ty));
            }
        }
    }
    out
}

/// Return `(variable_id, Option<member_index>)` of a builtin in the entry point interface.
pub fn builtin_var(m: &SpvModule, sc: u32, builtin: u32) -> Option<(u32, Option<u32>)> {
    for vid in m.interface() {
        let Some(&(ptr, c)) = m.vars.get(&vid) else {
            continue;
        };
        if c != sc {
            continue;
        }
        if m.decos
            .get(&vid)
            .and_then(|d| d.get(&DEC_BUILTIN))
            .is_some_and(|v| v.as_slice() == [builtin])
        {
            return Some((vid, None));
        }
        if let Ok((_, t)) = m.pointee(ptr) {
            for &span in &m.ins {
                let x = m.span_words(span);
                if (x[0] & 0xffff) == OP_MEMBER_DECORATE
                    && x.len() >= 5
                    && x[1] == t
                    && x[3] == DEC_BUILTIN
                    && x[4] == builtin
                {
                    return Some((vid, Some(x[2])));
                }
            }
        }
    }
    None
}

/// Map `function_name -> function_id` (preserves module order).
pub fn functions_named(m: &SpvModule) -> OrderedMap<u32, String> {
    let mut out = OrderedMap::new();
    for &span in &m.ins {
        let x = m.span_words(span);
        if (x[0] & 0xffff) == OP_FUNCTION && x.len() >= 3 {
            let name = m.names.get(&x[2]).cloned().unwrap_or_default();
            out.insert(x[2], name);
        }
    }
    out
}

/// Find a function ID by its exact `OpName`.
pub fn find_function_by_name(m: &SpvModule, target: &str) -> Option<u32> {
    for &span in &m.ins {
        let x = m.span_words(span);
        if (x[0] & 0xffff) == OP_FUNCTION
            && x.len() >= 3
            && m.names.get(&x[2]).map(String::as_str) == Some(target)
        {
            return Some(x[2]);
        }
    }
    None
}

/// Return `true` if the module uses any subgroup instruction or subgroup builtin.
pub fn subgroup_used(m: &SpvModule) -> bool {
    for &span in &m.ins {
        let x = m.span_words(span);
        let op = x[0] & 0xffff;
        if is_subgroup_op(op) {
            return true;
        }
        if op == OP_MEMBER_DECORATE
            && x.len() >= 5
            && x[3] == DEC_BUILTIN
            && is_subgroup_builtin(x[4])
        {
            return true;
        }
    }
    for d in m.decos.values() {
        if let Some(b) = d.get(&DEC_BUILTIN).and_then(|v| v.first().copied()) {
            if is_subgroup_builtin(b) {
                return true;
            }
        }
    }
    false
}

/// Sorted list of canonical capability names declared by the module.
pub fn capability_names(m: &SpvModule) -> Vec<String> {
    let uniq: BTreeSet<u32> = m.caps.iter().copied().collect();
    let mut names: Vec<String> = uniq.into_iter().map(cap_name_or_id).collect();
    names.sort();
    names
}

/// 16-byte rows of a uniform block `vid` read at constant indices -> `(sorted_byte_offsets, is_dynamic)`.
pub fn block_rows(m: &SpvModule, vid: u32) -> (Vec<u32>, bool) {
    let mut rows = BTreeSet::new();
    let mut dyn_idx = false;
    for &span in &m.ins {
        let x = m.span_words(span);
        let op = x[0] & 0xffff;
        if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN) && x.len() >= 4 && x[3] == vid
        {
            if x.len() < 6 {
                dyn_idx = true;
                continue;
            }
            match m.const_int(x[5]) {
                None => dyn_idx = true,
                Some(r) => {
                    let comp_off = if x.len() > 6 {
                        m.const_int(x[6]).map_or(0, |c| c.wrapping_mul(4))
                    } else {
                        0
                    };
                    rows.insert(r.wrapping_mul(16).wrapping_add(comp_off));
                }
            }
        } else if op == OP_LOAD && x.len() >= 4 && x[3] == vid {
            dyn_idx = true;
        }
    }
    (rows.into_iter().collect(), dyn_idx)
}

/// Colour outputs (fragment Output locations) written from `OpBitcast` results.
pub fn int_outputs(m: &SpvModule) -> BTreeSet<u32> {
    let outs = io(m, SC_OUTPUT);
    if outs.is_empty() {
        return BTreeSet::new();
    }
    let mut ptrs: FxHashMap<u32, u32> = outs.iter().map(|(&loc, &(var, _))| (var, loc)).collect();
    let var_loc = ptrs.clone();
    let mut bitcasts = FxHashSet::default();
    let mut stores = Vec::new();
    for &span in &m.ins {
        let x = m.span_words(span);
        let op = x[0] & 0xffff;
        if op == OP_BITCAST && x.len() >= 3 {
            bitcasts.insert(x[2]);
        } else if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN) && x.len() >= 4 {
            if let Some(&loc) = var_loc.get(&x[3]) {
                ptrs.insert(x[2], loc);
            }
        } else if op == OP_STORE && x.len() >= 3 {
            if let Some(&loc) = ptrs.get(&x[1]) {
                stores.push((loc, x[2]));
            }
        }
    }
    stores
        .into_iter()
        .filter_map(|(loc, val)| bitcasts.contains(&val).then_some(loc))
        .collect()
}

/// Colour outputs every store to which writes a constant; empty unless EVERY written output is such.
pub fn const_written_outputs(m: &SpvModule) -> BTreeSet<u32> {
    let mut consts = FxHashSet::default();
    for &span in &m.ins {
        let x = m.span_words(span);
        let op = x[0] & 0xffff;
        if matches!(op, OP_CONSTANT | OP_CONSTANT_COMPOSITE | OP_CONSTANT_NULL) && x.len() >= 3 {
            consts.insert(x[2]);
        }
    }
    let outs = io(m, SC_OUTPUT);
    let mut ptrs: FxHashMap<u32, u32> = outs.iter().map(|(&loc, &(var, _))| (var, loc)).collect();
    for &span in &m.ins {
        let x = m.span_words(span);
        let op = x[0] & 0xffff;
        if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN) && x.len() >= 4 {
            if let Some(&loc) = ptrs.get(&x[3]) {
                ptrs.insert(x[2], loc);
            }
        }
    }
    let mut stored: BTreeMap<u32, bool> = BTreeMap::new();
    for &span in &m.ins {
        let x = m.span_words(span);
        if (x[0] & 0xffff) == OP_STORE && x.len() >= 3 {
            if let Some(&loc) = ptrs.get(&x[1]) {
                let is_const = consts.contains(&x[2]);
                stored
                    .entry(loc)
                    .and_modify(|all_c| *all_c &= is_const)
                    .or_insert(is_const);
            }
        }
    }
    if !stored.is_empty() && stored.values().all(|&v| v) {
        stored.into_keys().collect()
    } else {
        BTreeSet::new()
    }
}

/// Bytes of the module's Workgroup variables (32-bit scalar/vector arrays); `None` for any other shape.
pub fn workgroup_bytes(m: &SpvModule) -> Option<usize> {
    let mut n = 0usize;
    for (&_vid, &(ptr, sc)) in m.vars.iter() {
        if sc != SC_WORKGROUP {
            continue;
        }
        let (_, pointee_ty) = m.pointee(ptr).ok()?;
        let (t, count) = m.strip_arrays(pointee_ty);
        let comps = if m.op(t) == Some(OP_TYPE_VECTOR) {
            m.type_words(t)?.get(3).copied()? as usize
        } else {
            1
        };
        let s = m.scalar_of(t);
        let sop = m.op(s)?;
        if !matches!(sop, OP_TYPE_INT | OP_TYPE_FLOAT) {
            return None;
        }
        let width = m.type_words(s)?.get(2).copied()?;
        if width != 32 || count == 0 {
            return None;
        }
        n = n.checked_add(4usize.checked_mul(comps)?.checked_mul(count as usize)?)?;
    }
    Some(n)
}

/// Single O(N) pass over `m.ins` returning `(atomic_vids, write_vids)` (matches `vk_android_build._img_usage`).
pub fn img_usage(m: &SpvModule) -> (HashSet<u32>, HashSet<u32>) {
    let mut chain_of: FxHashMap<u32, u32> = FxHashMap::default();
    let mut texel_ptrs: Vec<u32> = Vec::new();
    let mut load_of: FxHashMap<u32, u32> = FxHashMap::default();
    let mut written_loads: FxHashSet<u32> = FxHashSet::default();

    for &span in &m.ins {
        let x = m.span_words(span);
        let op = x[0] & 0xffff;
        if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN) && x.len() >= 4 {
            chain_of.insert(x[2], x[3]);
        } else if op == OP_IMAGE_TEXEL_POINTER && x.len() >= 4 {
            texel_ptrs.push(x[3]);
        } else if op == OP_LOAD && x.len() >= 4 {
            load_of.insert(x[2], x[3]);
        } else if op == OP_IMAGE_WRITE && x.len() >= 2 {
            written_loads.insert(x[1]);
        }
    }

    let mut atomic = HashSet::new();
    for ptr in texel_ptrs {
        atomic.insert(ptr);
        if let Some(&base) = chain_of.get(&ptr) {
            atomic.insert(base);
        }
    }
    let mut writes = atomic.clone();
    for lid in written_loads {
        if let Some(&ptr) = load_of.get(&lid) {
            writes.insert(ptr);
            if let Some(&base) = chain_of.get(&ptr) {
                writes.insert(base);
            }
        }
    }
    (atomic, writes)
}

/// Vertex inputs declared float that the shader only uses as integer bits (general `SpvModule` path).
/// Returns sorted list of input location numbers (which callers map to `{str(loc): "uint"}`).
pub fn integer_only_inputs(m: &SpvModule) -> Vec<u32> {
    // Build value_uses map: id -> Vec<(ins_idx, operand_pos)>
    let mut uses: FxHashMap<u32, Vec<(usize, usize)>> = FxHashMap::default();
    for (k, &span) in m.ins.iter().enumerate() {
        let x = m.span_words(span);
        let op = x[0] & 0xffff;
        match op {
            OP_ENTRY_POINT | OP_NAME | OP_DECORATE | OP_MEMBER_DECORATE => continue,
            OP_LOAD | OP_COMPOSITE_EXTRACT | OP_COPY_OBJECT | OP_BITCAST => {
                if x.len() > 3 {
                    uses.entry(x[3]).or_default().push((k, 3));
                }
            }
            OP_STORE => {
                if x.len() > 1 {
                    uses.entry(x[1]).or_default().push((k, 1));
                }
                if x.len() > 2 {
                    uses.entry(x[2]).or_default().push((k, 2));
                }
            }
            OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN => {
                for (p, &v) in x.iter().enumerate().skip(3) {
                    uses.entry(v).or_default().push((k, p));
                }
            }
            _ => {
                for (p, &v) in x.iter().enumerate().skip(1) {
                    uses.entry(v).or_default().push((k, p));
                }
            }
        }
    }

    fn int_bits(
        m: &SpvModule,
        uses: &FxHashMap<u32, Vec<(usize, usize)>>,
        val: u32,
        seen: &mut FxHashSet<u32>,
    ) -> bool {
        if !seen.insert(val) {
            return true;
        }
        let Some(users) = uses.get(&val) else {
            return false;
        };
        if users.is_empty() {
            return false;
        }
        for &(k, p) in users {
            let x = m.ins_words(k);
            let op = x[0] & 0xffff;
            if op == OP_BITCAST && x.len() >= 2 && m.int_type(m.scalar_of(x[1])).is_some() {
                continue;
            }
            if (op == OP_COPY_OBJECT || op == OP_COMPOSITE_EXTRACT) && p == 3 && x.len() >= 3 {
                if !int_bits(m, uses, x[2], seen) {
                    return false;
                }
                continue;
            }
            if op == OP_STORE && p == 2 && x.len() >= 2 {
                let var = x[1];
                if m.vars.get(&var).map(|&(_, sc)| sc) != Some(SC_FUNCTION) {
                    return false;
                }
                let var_users = uses.get(&var).map(Vec::as_slice).unwrap_or(&[]);
                if var_users.iter().any(|&(vk, _)| {
                    let yop = m.ins_op(vk);
                    yop != OP_LOAD && yop != OP_STORE
                }) {
                    return false;
                }
                for &(vk, vp) in var_users {
                    let y = m.ins_words(vk);
                    if (y[0] & 0xffff) == OP_LOAD
                        && vp == 3
                        && y.len() >= 3
                        && !int_bits(m, uses, y[2], seen)
                    {
                        return false;
                    }
                }
                continue;
            }
            return false;
        }
        true
    }

    let mut out = Vec::new();
    for (loc, (var, t)) in io(m, SC_INPUT) {
        if m.int_type(m.scalar_of(t)).is_some() {
            continue;
        }
        let mut vals = Vec::new();
        let mut ok = true;
        for &(k, p) in uses.get(&var).map(Vec::as_slice).unwrap_or(&[]) {
            let x = m.ins_words(k);
            let op = x[0] & 0xffff;
            if op == OP_LOAD && p == 3 && x.len() >= 3 {
                vals.push(x[2]);
            } else if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN)
                && p == 3
                && x.len() >= 3
            {
                for &(ak, ap) in uses.get(&x[2]).map(Vec::as_slice).unwrap_or(&[]) {
                    let y = m.ins_words(ak);
                    if (y[0] & 0xffff) == OP_LOAD && ap == 3 && y.len() >= 3 {
                        vals.push(y[2]);
                    } else {
                        ok = false;
                    }
                }
            } else {
                ok = false;
            }
        }
        if ok
            && !vals.is_empty()
            && vals
                .iter()
                .all(|&v| int_bits(m, &uses, v, &mut FxHashSet::default()))
        {
            out.push(loc);
        }
    }
    out.sort_unstable();
    out
}
