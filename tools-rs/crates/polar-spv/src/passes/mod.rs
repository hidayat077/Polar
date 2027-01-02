//! SPIR-V transformation passes ported with byte-exact parity from `dm/gfx/tools/vk_android_spv.py`.

pub mod caps;
pub mod gmem;
pub mod outputs;
pub mod promote;
pub mod subgroups;
pub mod textures;

use std::hash::BuildHasher;

use crate::consts::*;
use crate::error::{SpvError, SpvResult};
use crate::ir::{lit_string, op_word, spv_str_eq, FxHashMap, SpvModule};
use crate::reflect::builtin_var;

pub use caps::{
    formatless_storage_caps, precise_minmax, safe_inversesqrt, strip_unused_caps,
    txq_extra_components,
};
pub use gmem::cache_raw_loads;
pub use outputs::{
    alpha_test, buffer_block_to_storage, dual_source, gl_depth, init_outputs, per_primitive_inputs,
    private_viewport_index, private_viewport_mask, retype_outputs, tess_mode, tf_capture, TfStream,
};
pub use promote::{loop_pool_search, promote_locals, scale_identity, simplify_helpers};
pub use subgroups::{has_shuffle_lds_candidate, hmma_helper, hmma_lds, shuffle_lds, HmmaHelper};
pub use textures::{
    buffer_textures_split, lower_image_offsets, lower_sample_offsets, nonuniform_arrays,
    promote_pool_storage, query_image_loads,
};

/// Return the `GLSL.std.450` import ID, inserting one before `OpMemoryModel` if missing.
pub fn ensure_glsl(m: &mut SpvModule) -> SpvResult<u32> {
    for &span in &m.ins {
        let x = m.span_words(span);
        if (x[0] & 0xffff) == OP_EXT_INST_IMPORT
            && x.len() >= 3
            && spv_str_eq(&x[2..], "GLSL.std.450")
        {
            return Ok(x[1]);
        }
    }
    let id = m.new_id();
    let s = lit_string("GLSL.std.450");
    let at = m
        .ins
        .iter()
        .position(|&sp| (m.words[sp.off as usize] & 0xffff) == OP_MEMORY_MODEL)
        .ok_or_else(|| SpvError::Malformed("module has no OpMemoryModel".to_owned()))?;
    let mut inst = Vec::with_capacity(2 + s.len());
    inst.push(op_word(2 + s.len(), OP_EXT_INST_IMPORT));
    inst.push(id);
    inst.extend_from_slice(&s);
    let span = m.push_words(&inst);
    m.ins.insert(at, span);
    Ok(id)
}

/// Index in `m.ins` immediately after function `fid`'s first `OpLabel` and its `OpVariable`s.
pub fn first_block_insert_point(m: &SpvModule, fid: u32) -> SpvResult<usize> {
    let (a, _) = m.function_range(fid)?;
    let mut k = m.ins[a..]
        .iter()
        .position(|&sp| (m.words[sp.off as usize] & 0xffff) == OP_LABEL)
        .map(|rel| a + rel + 1)
        .ok_or_else(|| SpvError::Malformed(format!("function %{fid} has no OpLabel")))?;
    while k < m.ins.len() && m.ins_op(k) == OP_VARIABLE {
        k += 1;
    }
    Ok(k)
}

/// Find or create an `OpConstantComposite` of `vec4<f32>` holding `vals`.
pub fn vec4_const(m: &mut SpvModule, f32_ty: u32, vals: [f32; 4]) -> u32 {
    let vt = m.add_type(OP_TYPE_VECTOR, &[f32_ty, 4]);
    let ids = [
        m.add_const(f32_ty, vals[0].to_bits()),
        m.add_const(f32_ty, vals[1].to_bits()),
        m.add_const(f32_ty, vals[2].to_bits()),
        m.add_const(f32_ty, vals[3].to_bits()),
    ];
    for &span in &m.ins {
        let x = m.span_words(span);
        if (x[0] & 0xffff) == OP_CONSTANT_COMPOSITE && x.len() == 7 && x[1] == vt && x[3..7] == ids
        {
            return x[2];
        }
    }
    let c = m.new_id();
    let inst = [
        op_word(7, OP_CONSTANT_COMPOSITE),
        vt,
        c,
        ids[0],
        ids[1],
        ids[2],
        ids[3],
    ];
    m.insert_decl(&inst);
    c
}

/// Return the plain Input variable for `builtin`, creating and registering it if missing.
pub fn input_builtin(m: &mut SpvModule, builtin: u32, ty: u32) -> SpvResult<u32> {
    if let Some((v, None)) = builtin_var(m, SC_INPUT, builtin) {
        return Ok(v);
    }
    let p = m.add_type(OP_TYPE_POINTER, &[SC_INPUT, ty]);
    let v = m.new_id();
    m.insert_decl(&[op_word(4, OP_VARIABLE), p, v, SC_INPUT]);
    let dec_at = m
        .ins
        .iter()
        .position(|&sp| (m.words[sp.off as usize] & 0xffff) == OP_DECORATE)
        .ok_or_else(|| SpvError::InvalidShape("module has no OpDecorate".to_owned()))?;
    let dec_span = m.push_words(&[op_word(4, OP_DECORATE), v, DEC_BUILTIN, builtin]);
    m.ins.insert(dec_at, dec_span);
    m.append_entry_interface(&[v])?;
    m.reindex();
    Ok(v)
}

/// Word index of the literal `ImageOperandsMask` bitfield for SPIR-V image sample, fetch,
/// gather, read, and write instructions (matches `vk_android_spv.py::_MAYBE_IDS_MASK_AT`).
#[inline]
pub const fn image_operands_mask_at(op: u32) -> Option<usize> {
    match op {
        87 | 88 | 91 | 92 | 95 | 98 => Some(5),
        89 | 90 | 93 | 94 | 96 | 97 => Some(6),
        99 => Some(4),
        _ => None,
    }
}

/// Return the words of a function-body instruction that may be SSA IDs (matches `vk_android_spv.py::maybe_ids`).
pub fn maybe_ids(x: &[u32]) -> Vec<u32> {
    if x.len() <= 1 {
        return Vec::new();
    }
    let op = x[0] & 0xffff;
    if op == OP_EXT_INST {
        let mut out = Vec::with_capacity(x.len().saturating_sub(2));
        if x.len() > 1 {
            out.push(x[1]);
        }
        if x.len() > 3 {
            out.push(x[3]);
        }
        if x.len() > 5 {
            out.extend_from_slice(&x[5..]);
        }
        return out;
    }
    if op == OP_COMPOSITE_EXTRACT {
        return x[1..x.len().min(4)].to_vec();
    }
    if op == OP_COMPOSITE_INSERT || op == OP_VECTOR_SHUFFLE {
        return x[1..x.len().min(5)].to_vec();
    }
    if op == OP_SWITCH {
        let mut out = Vec::new();
        if x.len() > 1 {
            out.push(x[1]);
        }
        if x.len() > 2 {
            out.push(x[2]);
        }
        let mut i = 4;
        while i < x.len() {
            out.push(x[i]);
            i += 2;
        }
        return out;
    }
    if let Some(ma) = image_operands_mask_at(op) {
        if x.len() > ma {
            let mut out = Vec::with_capacity(x.len() - 2);
            out.extend_from_slice(&x[1..ma]);
            out.extend_from_slice(&x[ma + 1..]);
            return out;
        }
    }
    x[1..].to_vec()
}

/// Remap SSA operand IDs in instruction `x` according to `remap` (matches `vk_android_spv.py::_remap_operands`).
pub fn remap_operands_map<S: BuildHasher>(
    x: &mut [u32],
    remap: &std::collections::HashMap<u32, u32, S>,
) {
    let op = x[0] & 0xffff;
    let len = x.len();
    if op == OP_EXT_INST {
        for w in x.iter_mut().skip(5) {
            if let Some(&v) = remap.get(w) {
                *w = v;
            }
        }
    } else if op == OP_COMPOSITE_EXTRACT {
        if len > 3 {
            if let Some(&v) = remap.get(&x[3]) {
                x[3] = v;
            }
        }
    } else if op == OP_COMPOSITE_INSERT || op == OP_VECTOR_SHUFFLE {
        if len > 3 {
            if let Some(&v) = remap.get(&x[3]) {
                x[3] = v;
            }
        }
        if len > 4 {
            if let Some(&v) = remap.get(&x[4]) {
                x[4] = v;
            }
        }
    } else if op == OP_LOOP_MERGE || op == OP_SELECTION_MERGE {
        // nothing
    } else if op == OP_SWITCH {
        if len > 1 {
            if let Some(&v) = remap.get(&x[1]) {
                x[1] = v;
            }
        }
    } else if is_no_result_op(op) {
        let mask_at = image_operands_mask_at(op);
        for (i, w) in x.iter_mut().enumerate().skip(1) {
            if mask_at == Some(i) {
                continue;
            }
            if let Some(&v) = remap.get(w) {
                *w = v;
            }
        }
    } else {
        let mask_at = image_operands_mask_at(op);
        for (i, w) in x.iter_mut().enumerate().skip(3) {
            if mask_at == Some(i) {
                continue;
            }
            if let Some(&v) = remap.get(w) {
                *w = v;
            }
        }
    }
}

/// Structural value-numbering key interned to compact `u32` IDs (`BlockValues`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum RawValKey {
    Id(u32),
    Ld(u32, u32),
    In(Vec<u32>),
    Op(u32, u32, u32),
    SyntheticD1(usize),
}

/// Intra-block value numbering matching `vk_android_spv.py::BlockValues`.
pub struct BlockValues {
    intern: FxHashMap<RawValKey, u32>,
    next_vn: u32,
    inptr: FxHashMap<u32, Vec<u32>>,
    fvars: FxHashMap<u32, ()>,
    fbase: FxHashMap<u32, u32>,
    ver: FxHashMap<u32, u32>,
    stored: FxHashMap<u32, u32>,
    vn: FxHashMap<u32, u32>,
}

impl BlockValues {
    pub fn new() -> Self {
        Self {
            intern: FxHashMap::default(),
            next_vn: 1,
            inptr: FxHashMap::default(),
            fvars: FxHashMap::default(),
            fbase: FxHashMap::default(),
            ver: FxHashMap::default(),
            stored: FxHashMap::default(),
            vn: FxHashMap::default(),
        }
    }

    fn intern_key(&mut self, key: RawValKey) -> u32 {
        if let Some(&id) = self.intern.get(&key) {
            return id;
        }
        let id = self.next_vn;
        self.next_vn += 1;
        self.intern.insert(key, id);
        id
    }

    pub fn function(&mut self) {
        self.fvars.clear();
        self.fbase.clear();
        self.ver.clear();
        self.stored.clear();
        self.vn.clear();
    }

    pub fn block(&mut self) {
        self.stored.clear();
    }

    pub fn val_num(&mut self, id: u32) -> u32 {
        if let Some(&v) = self.vn.get(&id) {
            v
        } else {
            self.intern_key(RawValKey::Id(id))
        }
    }

    pub fn key_of_var(&mut self, p: u32) -> u32 {
        if let Some(&stored_val) = self.stored.get(&p) {
            self.val_num(stored_val)
        } else {
            let b = self.fbase.get(&p).copied().unwrap_or(p);
            let ver = self.ver.get(&b).copied().unwrap_or(0);
            self.intern_key(RawValKey::Ld(b, ver))
        }
    }

    pub fn bump(&mut self, p: u32) {
        let b = self.fbase.get(&p).copied().unwrap_or(p);
        *self.ver.entry(b).or_insert(0) += 1;
        self.stored.remove(&b);
    }

    /// Record a synthetic store of a fresh `('d1', seq_len)` value into `ptr` (used by `hmma_lds`).
    pub fn see_synthetic_store(&mut self, ptr: u32, tag: usize) {
        if self.fvars.contains_key(&ptr) || self.fbase.contains_key(&ptr) {
            self.bump(ptr);
            if self.fvars.contains_key(&ptr) {
                let synth_vn = self.intern_key(RawValKey::SyntheticD1(tag));
                // Map a unique high sentinel ID to `synth_vn` so `stored` resolves to it.
                let sentinel = u32::MAX - (tag as u32);
                self.vn.insert(sentinel, synth_vn);
                self.stored.insert(ptr, sentinel);
            }
        }
    }

    pub fn see(&mut self, m: &SpvModule, x: &[u32]) {
        if x.is_empty() {
            return;
        }
        let op = x[0] & 0xffff;
        if op == OP_FUNCTION {
            self.function();
        } else if op == OP_LABEL {
            self.block();
        } else if (op == OP_VARIABLE && x.len() > 3 && x[3] == SC_FUNCTION)
            || (op == OP_FUNCTION_PARAMETER
                && x.len() >= 3
                && m.op(x[1]) == Some(OP_TYPE_POINTER)
                && m.type_words(x[1]).and_then(|tw| tw.get(2).copied()) == Some(SC_FUNCTION))
        {
            self.fvars.insert(x[2], ());
        } else if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN)
            && x.len() >= 4
            && (self.fvars.contains_key(&x[3]) || self.fbase.contains_key(&x[3]))
        {
            let base = self.fbase.get(&x[3]).copied().unwrap_or(x[3]);
            self.fbase.insert(x[2], base);
        } else if op == OP_STORE
            && x.len() >= 3
            && (self.fvars.contains_key(&x[1]) || self.fbase.contains_key(&x[1]))
        {
            self.bump(x[1]);
            if self.fvars.contains_key(&x[1]) {
                self.stored.insert(x[1], x[2]);
            }
        } else if op == OP_LOAD && x.len() >= 4 && self.fvars.contains_key(&x[3]) {
            let kv = self.key_of_var(x[3]);
            self.vn.insert(x[2], kv);
        } else if op == OP_LOAD
            && x.len() >= 4
            && (self.inptr.contains_key(&x[3])
                || m.vars.get(&x[3]).map(|&(_, sc)| sc) == Some(SC_INPUT))
        {
            let key_vec = self.inptr.get(&x[3]).cloned().unwrap_or_else(|| vec![x[3]]);
            let k = self.intern_key(RawValKey::In(key_vec));
            self.vn.insert(x[2], k);
        } else if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN)
            && x.len() >= 4
            && m.vars.get(&x[3]).map(|&(_, sc)| sc) == Some(SC_INPUT)
            && x[4..].iter().all(|i| m.consts.contains_key(i))
        {
            let mut key_vec = Vec::with_capacity(x.len() - 3);
            key_vec.push(x[3]);
            key_vec.extend_from_slice(&x[4..]);
            self.inptr.insert(x[2], key_vec);
        } else if (op == OP_BITCAST || op == OP_COPY_OBJECT) && x.len() >= 4 {
            let v = self.val_num(x[3]);
            self.vn.insert(x[2], v);
        } else if is_vn_op(op) && x.len() >= 5 {
            let a = self.val_num(x[3]);
            let b = self.val_num(x[4]);
            let k = self.intern_key(RawValKey::Op(op, a, b));
            self.vn.insert(x[2], k);
        } else if op == OP_FUNCTION_CALL && x.len() > 4 {
            for &p in &x[4..] {
                if self.fvars.contains_key(&p) || self.fbase.contains_key(&p) {
                    self.bump(p);
                }
            }
        }
    }
}

impl Default for BlockValues {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remap_operands_preserves_image_operands_mask_literal() {
        let mut remap = FxHashMap::default();
        remap.insert(64, 999);
        remap.insert(8, 888);
        remap.insert(100, 200);
        remap.insert(99, 299);
        remap.insert(7, 17);

        // OpImageFetch (95): mask word at index 5 (`0x40 = 64`, Sample) must stay literal.
        let mut fetch = [op_word(7, OP_IMAGE_FETCH), 10, 11, 100, 99, 64, 7];
        remap_operands_map(&mut fetch, &remap);
        assert_eq!(
            fetch,
            [op_word(7, OP_IMAGE_FETCH), 10, 11, 200, 299, 64, 17]
        );

        // OpImageWrite (99, no-result op): mask word at index 4 (`0x08 = 8`, ConstOffset) must stay literal.
        let mut write = [op_word(6, OP_IMAGE_WRITE), 100, 99, 7, 8, 64];
        remap_operands_map(&mut write, &remap);
        assert_eq!(write, [op_word(6, OP_IMAGE_WRITE), 200, 299, 17, 8, 999]);
    }
}
