//! Flat-buffer SPIR-V binary IR (`SpvModule`).
//!
//! All instruction words live in a single append-only `Vec<u32>` buffer indexed by
//! compact `InsSpan { off, len }` records (8 bytes each). Parsing a large SPIR-V module
//! performs only two allocations (`words` + `ins`) rather than one `Vec<u32>` per
//! instruction, while supporting O(1) slice access, in-place mutation, and deterministic
//! insertion order matching `dm/gfx/tools/vk_android_spv.py::Module`.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hash, Hasher};

use crate::consts::*;
use crate::error::{SpvError, SpvResult};

const FX_SEED: u64 = 0x517c_c1b7_2722_0a95;

/// Deterministic non-cryptographic `BuildHasher` (FxHash) for lookup-only ID maps/sets.
///
/// Never iterate `FxHashMap` / `FxHashSet` in a way that determines SPIR-V ID or declaration order.
#[derive(Debug, Default, Clone, Copy)]
pub struct FxBuildHasher;

impl BuildHasher for FxBuildHasher {
    type Hasher = FxHasher;

    #[inline]
    fn build_hasher(&self) -> FxHasher {
        FxHasher(0)
    }
}

/// Fast pure-Rust FxHash state (~10× faster than SipHash on integer SPIR-V IDs).
#[derive(Debug, Default, Clone, Copy)]
pub struct FxHasher(u64);

impl FxHasher {
    #[inline]
    fn add(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(FX_SEED);
    }
}

impl Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let (chunks, rem) = bytes.as_chunks::<8>();
        for &c in chunks {
            self.add(u64::from_ne_bytes(c));
        }
        if !rem.is_empty() {
            let mut tail = [0u8; 8];
            tail[..rem.len()].copy_from_slice(rem);
            self.add(u64::from_ne_bytes(tail));
        }
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.add(u64::from(i));
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add(i);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add(i as u64);
    }

    #[inline]
    fn write_i32(&mut self, i: i32) {
        self.add(i as u64);
    }
}

/// Deterministic fast hash map for lookup-only ID tables.
pub type FxHashMap<K, V> = HashMap<K, V, FxBuildHasher>;

/// Deterministic fast hash set for membership-only ID tables.
pub type FxHashSet<K> = std::collections::HashSet<K, FxBuildHasher>;

/// Insertion-order-preserving map backed by a dense `Vec` and an index `FxHashMap`.
///
/// Mirrors Python 3.7+ `dict` iteration order so ID allocation and declaration emission
/// are 100% deterministic and byte-identical to `vk_android_spv.py`.
#[derive(Debug, Clone)]
pub struct OrderedMap<K, V> {
    entries: Vec<(K, V)>,
    index: FxHashMap<K, usize>,
}

impl<K: Eq + Hash + Copy, V> Default for OrderedMap<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: Eq + Hash + Copy, V> OrderedMap<K, V> {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            index: FxHashMap::default(),
        }
    }

    pub fn with_capacity(cap: usize) -> Self {
        Self {
            entries: Vec::with_capacity(cap),
            index: FxHashMap::with_capacity_and_hasher(cap, FxBuildHasher),
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.index.clear();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains_key(&self, k: &K) -> bool {
        self.index.contains_key(k)
    }

    pub fn get(&self, k: &K) -> Option<&V> {
        self.index
            .get(k)
            .and_then(|&idx| self.entries.get(idx))
            .map(|(_, v)| v)
    }

    pub fn get_mut(&mut self, k: &K) -> Option<&mut V> {
        let idx = *self.index.get(k)?;
        self.entries.get_mut(idx).map(|(_, v)| v)
    }

    /// Insert or overwrite `k`. Preserves first-insertion position when updating an existing key.
    pub fn insert(&mut self, k: K, v: V) -> Option<V> {
        if let Some(&idx) = self.index.get(&k) {
            if let Some((_, slot)) = self.entries.get_mut(idx) {
                return Some(std::mem::replace(slot, v));
            }
        }
        let idx = self.entries.len();
        self.entries.push((k, v));
        self.index.insert(k, idx);
        None
    }

    /// Remove `k` while preserving the relative order of all remaining entries.
    pub fn remove(&mut self, k: &K) -> Option<V> {
        let idx = self.index.remove(k)?;
        let (_, val) = self.entries.remove(idx);
        for (i, (ek, _)) in self.entries.iter().enumerate().skip(idx) {
            self.index.insert(*ek, i);
        }
        Some(val)
    }

    /// Get mutable reference to entry for `k`, inserting `default()` if absent.
    pub fn entry_or_default(&mut self, k: K) -> &mut V
    where
        V: Default,
    {
        if !self.index.contains_key(&k) {
            let idx = self.entries.len();
            self.entries.push((k, V::default()));
            self.index.insert(k, idx);
        }
        // Safe because we just inserted `k` if it was missing.
        let idx = self.index.get(&k).copied().unwrap_or(0);
        &mut self.entries[idx].1
    }

    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.entries.iter().map(|(k, v)| (k, v))
    }

    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.entries.iter().map(|(k, _)| k)
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.iter().map(|(_, v)| v)
    }
}

/// Compact offset/length span of a single SPIR-V instruction inside `SpvModule::words`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InsSpan {
    pub off: u32,
    pub len: u32,
}

/// Decode a NUL-terminated literal string starting at `words[start]`.
///
/// Returns `(decoded_string, index_of_word_after_string)`.
pub fn string_at(words: &[u32], mut i: usize) -> (String, usize) {
    let mut out = Vec::new();
    let nw = words.len();
    while i < nw {
        let w = words[i];
        i += 1;
        let b = w.to_le_bytes();
        if let Some(nul) = b.iter().position(|&c| c == 0) {
            out.extend_from_slice(&b[..nul]);
            break;
        }
        out.extend_from_slice(&b);
    }
    (String::from_utf8_lossy(&out).into_owned(), i)
}

/// Compare a SPIR-V literal string in `words` against an ASCII/UTF-8 byte slice without allocating.
pub fn spv_str_eq(words: &[u32], target: &str) -> bool {
    let tb = target.as_bytes();
    let max_bytes = words.len().saturating_mul(4);
    if tb.len() >= max_bytes {
        return false;
    }
    for (idx, &expected) in tb.iter().enumerate() {
        let w = words[idx / 4];
        let b = ((w >> ((idx % 4) * 8)) & 0xff) as u8;
        if b != expected {
            return false;
        }
    }
    let nul_idx = tb.len();
    let w = words[nul_idx / 4];
    let b = ((w >> ((nul_idx % 4) * 8)) & 0xff) as u8;
    b == 0
}

/// Encode a UTF-8 string as NUL-terminated, 4-byte-padded little-endian SPIR-V literal words.
pub fn lit_string(text: &str) -> Vec<u32> {
    let tb = text.as_bytes();
    let nbytes = tb.len() + 1;
    let nwords = nbytes.div_ceil(4);
    let mut out = vec![0u32; nwords];
    for (idx, &b) in tb.iter().enumerate() {
        out[idx / 4] |= u32::from(b) << ((idx % 4) * 8);
    }
    out
}

/// Encode a SPIR-V instruction word 0 (`(word_count << 16) | opcode`).
#[inline]
pub const fn op_word(word_count: usize, opcode: u32) -> u32 {
    ((word_count as u32) << 16) | (opcode & 0xffff)
}

/// Flat-buffer SPIR-V module representation.
#[derive(Debug, Clone)]
pub struct SpvModule {
    /// 5-word SPIR-V header: `[magic, version, generator, bound, schema]`.
    pub header: [u32; 5],
    /// Flat backing storage for instruction words (append-only; `InsSpan` references slices here).
    pub words: Vec<u32>,
    /// Ordered list of live instructions in the module.
    pub ins: Vec<InsSpan>,
    /// Optional conservative `SPV_NEED_*` bitmask populated by `prepass_bytes()`.
    pub needs: Option<u32>,

    // Indexed metadata (mirrors `vk_android_spv.py::Module.index()`)
    pub names: OrderedMap<u32, String>,
    pub decos: OrderedMap<u32, OrderedMap<u32, Vec<u32>>>,
    pub types: OrderedMap<u32, InsSpan>,
    pub consts: OrderedMap<u32, (u32, Vec<u32>)>,
    pub vars: OrderedMap<u32, (u32, u32)>,
    pub caps: Vec<u32>,
    pub exts: Vec<String>,
    pub modes: Vec<Vec<u32>>,
    pub entry: Option<InsSpan>,
}

impl SpvModule {
    /// Parse a binary SPIR-V module from little-endian bytes.
    pub fn from_bytes(data: &[u8]) -> SpvResult<Self> {
        if !data.len().is_multiple_of(4) || data.len() < 20 {
            return Err(SpvError::Malformed(
                "not a SPIR-V module (length)".to_owned(),
            ));
        }
        let nw = data.len() / 4;
        let mut header = [0u32; 5];
        for (i, slot) in header.iter_mut().enumerate() {
            let b = &data[i * 4..i * 4 + 4];
            *slot = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        }
        if header[0] != MAGIC {
            return Err(SpvError::Malformed(
                "not a SPIR-V module (magic)".to_owned(),
            ));
        }

        let body_words = nw - 5;
        let mut words = Vec::with_capacity(body_words);
        for &chunk in data[20..].as_chunks::<4>().0 {
            words.push(u32::from_le_bytes(chunk));
        }
        Self::from_header_and_words(header, words)
    }

    /// Parse a SPIR-V module from an already-decoded word slice (including the 5-word header).
    pub fn from_words(all_words: &[u32]) -> SpvResult<Self> {
        if all_words.len() < 5 {
            return Err(SpvError::Malformed(
                "not a SPIR-V module (length)".to_owned(),
            ));
        }
        let header = [
            all_words[0],
            all_words[1],
            all_words[2],
            all_words[3],
            all_words[4],
        ];
        if header[0] != MAGIC {
            return Err(SpvError::Malformed(
                "not a SPIR-V module (magic)".to_owned(),
            ));
        }
        Self::from_header_and_words(header, all_words[5..].to_vec())
    }

    /// Parse a SPIR-V module taking ownership of an already-decoded word buffer (including the
    /// 5-word header), shifting out the header in place without allocating a second copy.
    pub fn from_words_owned(mut all_words: Vec<u32>) -> SpvResult<Self> {
        if all_words.len() < 5 {
            return Err(SpvError::Malformed(
                "not a SPIR-V module (length)".to_owned(),
            ));
        }
        let header = [
            all_words[0],
            all_words[1],
            all_words[2],
            all_words[3],
            all_words[4],
        ];
        if header[0] != MAGIC {
            return Err(SpvError::Malformed(
                "not a SPIR-V module (magic)".to_owned(),
            ));
        }
        all_words.drain(..5);
        Self::from_header_and_words(header, all_words)
    }

    fn from_header_and_words(header: [u32; 5], words: Vec<u32>) -> SpvResult<Self> {
        let nw = words.len();
        let mut ins = Vec::with_capacity(nw / 3 + 8);
        let mut i = 0usize;
        while i < nw {
            let n = (words[i] >> 16) as usize;
            if n == 0 || i + n > nw {
                return Err(SpvError::Malformed(format!(
                    "malformed SPIR-V instruction at word {}",
                    i + 5
                )));
            }
            ins.push(InsSpan {
                off: i as u32,
                len: n as u32,
            });
            i += n;
        }

        let mut m = Self {
            header,
            words,
            ins,
            needs: None,
            names: OrderedMap::new(),
            decos: OrderedMap::new(),
            types: OrderedMap::new(),
            consts: OrderedMap::new(),
            vars: OrderedMap::new(),
            caps: Vec::new(),
            exts: Vec::new(),
            modes: Vec::new(),
            entry: None,
        };
        m.reindex();
        Ok(m)
    }

    /// Rebuild all indexed tables from `self.ins` and `self.words` (matches `Module.index()`).
    pub fn reindex(&mut self) {
        self.names.clear();
        self.decos.clear();
        self.types.clear();
        self.consts.clear();
        self.vars.clear();
        self.caps.clear();
        self.exts.clear();
        self.modes.clear();
        self.entry = None;

        let mut fn_at = self.ins.len();
        for (k, &span) in self.ins.iter().enumerate() {
            let x = &self.words[span.off as usize..(span.off + span.len) as usize];
            let op = x[0] & 0xffff;
            if op == OP_FUNCTION {
                fn_at = k;
                break;
            }
            if op == OP_NAME && x.len() >= 3 {
                self.names.insert(x[1], string_at(x, 2).0);
            } else if op == OP_DECORATE && x.len() >= 3 {
                let d = self.decos.entry_or_default(x[1]);
                d.insert(x[2], x[3..].to_vec());
            } else if op == OP_CAPABILITY && x.len() >= 2 {
                self.caps.push(x[1]);
            } else if op == OP_EXTENSION && x.len() >= 2 {
                self.exts.push(string_at(x, 1).0);
            } else if op == OP_ENTRY_POINT {
                self.entry = Some(span);
            } else if op == OP_EXECUTION_MODE && x.len() >= 2 {
                self.modes.push(x[2..].to_vec());
            } else if (19..=39).contains(&op) && x.len() >= 2 {
                self.types.insert(x[1], span);
            } else if op == OP_CONSTANT && x.len() >= 3 {
                self.consts.insert(x[2], (x[1], x[3..].to_vec()));
            } else if op == OP_VARIABLE && x.len() >= 4 {
                self.vars.insert(x[2], (x[1], x[3]));
            }
        }
        for &span in &self.ins[fn_at..] {
            let x = &self.words[span.off as usize..(span.off + span.len) as usize];
            if (x[0] & 0xffff) == OP_VARIABLE && x.len() >= 4 {
                self.vars.insert(x[2], (x[1], x[3]));
            }
        }
    }

    /// Serialize the module to little-endian SPIR-V bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        let total_words: usize = 5 + self.ins.iter().map(|s| s.len as usize).sum::<usize>();
        let mut out = Vec::with_capacity(total_words * 4);
        for &w in &self.header {
            out.extend_from_slice(&w.to_le_bytes());
        }
        for &span in &self.ins {
            let slice = self.span_words(span);
            for &w in slice {
                out.extend_from_slice(&w.to_le_bytes());
            }
        }
        out
    }

    /// Serialize the module to flat `Vec<u32>` words (including the 5-word header).
    pub fn to_words(&self) -> Vec<u32> {
        let total_words: usize = 5 + self.ins.iter().map(|s| s.len as usize).sum::<usize>();
        let mut out = Vec::with_capacity(total_words);
        out.extend_from_slice(&self.header);
        for &span in &self.ins {
            out.extend_from_slice(self.span_words(span));
        }
        out
    }

    /// Return the word slice for an `InsSpan`.
    #[inline]
    pub fn span_words(&self, span: InsSpan) -> &[u32] {
        &self.words[span.off as usize..(span.off + span.len) as usize]
    }

    /// Return the mutable word slice for an `InsSpan`.
    #[inline]
    pub fn span_words_mut(&mut self, span: InsSpan) -> &mut [u32] {
        &mut self.words[span.off as usize..(span.off + span.len) as usize]
    }

    /// Return the word slice for instruction index `k`.
    #[inline]
    pub fn ins_words(&self, k: usize) -> &[u32] {
        self.span_words(self.ins[k])
    }

    /// Return the mutable word slice for instruction index `k`.
    #[inline]
    pub fn ins_words_mut(&mut self, k: usize) -> &mut [u32] {
        let span = self.ins[k];
        self.span_words_mut(span)
    }

    /// Return the opcode of instruction index `k`.
    #[inline]
    pub fn ins_op(&self, k: usize) -> u32 {
        self.words[self.ins[k].off as usize] & 0xffff
    }

    /// Append raw words of a new instruction to the backing buffer and return its `InsSpan`.
    #[inline]
    pub fn push_words(&mut self, inst: &[u32]) -> InsSpan {
        let off = self.words.len() as u32;
        self.words.extend_from_slice(inst);
        InsSpan {
            off,
            len: inst.len() as u32,
        }
    }

    /// Replace instruction at index `k` with new words (in-place if same length, else append).
    pub fn replace_ins(&mut self, k: usize, inst: &[u32]) {
        let span = self.ins[k];
        if span.len as usize == inst.len() {
            self.words[span.off as usize..(span.off + span.len) as usize].copy_from_slice(inst);
        } else {
            let new_span = self.push_words(inst);
            self.ins[k] = new_span;
        }
    }

    /// Allocate the next SSA ID (increments `header[3]`).
    #[inline]
    pub fn new_id(&mut self) -> u32 {
        let id = self.header[3];
        self.header[3] = id.wrapping_add(1);
        id
    }

    /// Return the two-letter stage tag of the module's entry point (`"vs"`, `"ps"`, `"cs"`, ...).
    pub fn model(&self) -> Option<&'static str> {
        let ep = self.span_words(self.entry?);
        if ep.len() < 2 {
            return None;
        }
        exec_model_name(ep[1])
    }

    /// Return the entry point's function ID.
    pub fn entry_function(&self) -> SpvResult<u32> {
        let ep = self
            .entry
            .ok_or_else(|| SpvError::InvalidShape("module has no OpEntryPoint".to_owned()))?;
        let w = self.span_words(ep);
        if w.len() < 3 {
            return Err(SpvError::Malformed("truncated OpEntryPoint".to_owned()));
        }
        Ok(w[2])
    }

    /// Return the entry point interface variable IDs.
    pub fn interface(&self) -> Vec<u32> {
        let Some(ep) = self.entry else {
            return Vec::new();
        };
        let w = self.span_words(ep);
        if w.len() <= 3 {
            return Vec::new();
        }
        let (_, k) = string_at(w, 3);
        w[k..].to_vec()
    }

    /// Return the opcode of type `ident`, or `None` if not a declared type.
    #[inline]
    pub fn op(&self, ident: u32) -> Option<u32> {
        self.types
            .get(&ident)
            .map(|&s| self.words[s.off as usize] & 0xffff)
    }

    /// Return the words of type `ident`.
    #[inline]
    pub fn type_words(&self, ident: u32) -> Option<&[u32]> {
        self.types.get(&ident).map(|&s| self.span_words(s))
    }

    /// For an `OpTypePointer`, return `(storage_class, pointee_type)`.
    pub fn pointee(&self, ptr: u32) -> SpvResult<(u32, u32)> {
        let t = self
            .type_words(ptr)
            .ok_or_else(|| SpvError::InvalidShape(format!("unknown pointer type %{ptr}")))?;
        if t.len() < 4 {
            return Err(SpvError::Malformed(format!(
                "truncated OpTypePointer %{ptr}"
            )));
        }
        Ok((t[2], t[3]))
    }

    /// Strip nested `OpTypeArray` / `OpTypeRuntimeArray` wrappers -> `(element_type, count)`.
    /// Returns `count = 0` for a runtime array.
    pub fn strip_arrays(&self, mut t: u32) -> (u32, u32) {
        let mut count = 1u32;
        while let Some(op) = self.op(t) {
            if op == OP_TYPE_RUNTIME_ARRAY {
                count = 0;
                if let Some(tw) = self.type_words(t) {
                    if tw.len() >= 3 {
                        t = tw[2];
                        continue;
                    }
                }
                break;
            } else if op == OP_TYPE_ARRAY {
                if let Some(tw) = self.type_words(t) {
                    if tw.len() >= 4 {
                        let n = self
                            .consts
                            .get(&tw[3])
                            .and_then(|(_, v)| v.first().copied())
                            .unwrap_or(0);
                        count = count.wrapping_mul(n);
                        t = tw[2];
                        continue;
                    }
                }
                break;
            } else {
                break;
            }
        }
        (t, count)
    }

    /// Return `(width, signed)` if `t` is an `OpTypeInt`, else `None`.
    pub fn int_type(&self, t: u32) -> Option<(u32, u32)> {
        let x = self.type_words(t)?;
        if (x[0] & 0xffff) == OP_TYPE_INT && x.len() >= 4 {
            Some((x[2], x[3]))
        } else {
            None
        }
    }

    /// Return the scalar component type of a vector, or `t` itself for a scalar.
    pub fn scalar_of(&self, t: u32) -> u32 {
        if let Some(x) = self.type_words(t) {
            if (x[0] & 0xffff) == OP_TYPE_VECTOR && x.len() >= 3 {
                return x[2];
            }
        }
        t
    }

    /// Find an existing type matching `(op, operands)` in declaration order.
    pub fn find_type(&self, op: u32, operands: &[u32]) -> Option<u32> {
        for (&id, &span) in self.types.iter() {
            let x = self.span_words(span);
            if (x[0] & 0xffff) == op && x.len() >= 2 && &x[2..] == operands {
                return Some(id);
            }
        }
        None
    }

    /// Return the insertion index right before the first `OpFunction` (or end of module).
    pub fn first_fn_index(&self) -> usize {
        self.ins
            .iter()
            .position(|&s| (self.words[s.off as usize] & 0xffff) == OP_FUNCTION)
            .unwrap_or(self.ins.len())
    }

    /// Insert a declaration right before the first `OpFunction`.
    pub fn insert_decl(&mut self, inst: &[u32]) -> InsSpan {
        let at = self.first_fn_index();
        let span = self.push_words(inst);
        self.ins.insert(at, span);
        span
    }

    /// Return an existing type with `(op, operands)`, or declare a new one before the first function.
    pub fn add_type(&mut self, op: u32, operands: &[u32]) -> u32 {
        if let Some(id) = self.find_type(op, operands) {
            return id;
        }
        let id = self.new_id();
        let mut inst = Vec::with_capacity(2 + operands.len());
        inst.push(op_word(2 + operands.len(), op));
        inst.push(id);
        inst.extend_from_slice(operands);
        let span = self.insert_decl(&inst);
        self.types.insert(id, span);
        id
    }

    /// Return an existing single-word `OpConstant(ty, value)`, or declare a new one before the first function.
    pub fn add_const(&mut self, ty: u32, value: u32) -> u32 {
        for (&id, (t, v)) in self.consts.iter() {
            if *t == ty && v.len() == 1 && v[0] == value {
                return id;
            }
        }
        let id = self.new_id();
        let inst = [op_word(4, OP_CONSTANT), ty, id, value];
        self.insert_decl(&inst);
        self.consts.insert(id, (ty, vec![value]));
        id
    }

    /// Rewrite `DescriptorSet` and `Binding` decorations for resource variable `vid`.
    pub fn set_binding(&mut self, vid: u32, set: u32, binding: u32) {
        let mut first: Option<usize> = None;
        for k in 0..self.ins.len() {
            let span = self.ins[k];
            let x = self.span_words_mut(span);
            let op = x[0] & 0xffff;
            if op == OP_FUNCTION {
                break;
            }
            if op == OP_DECORATE && x.len() >= 4 && x[1] == vid {
                if first.is_none() {
                    first = Some(k);
                }
                if x[2] == DEC_SET {
                    x[3] = set;
                } else if x[2] == DEC_BINDING {
                    x[3] = binding;
                }
            }
        }
        let had_set = self
            .decos
            .get(&vid)
            .is_some_and(|d| d.contains_key(&DEC_SET));
        if !had_set {
            if let Some(at) = first {
                let span = self.push_words(&[op_word(4, OP_DECORATE), vid, DEC_SET, set]);
                self.ins.insert(at, span);
            }
        }
        let d = self.decos.entry_or_default(vid);
        d.insert(DEC_SET, vec![set]);
        d.insert(DEC_BINDING, vec![binding]);
    }

    /// Return `(start_idx, end_idx)` (inclusive) of function `fid` (`OpFunction` .. `OpFunctionEnd`).
    pub fn function_range(&self, fid: u32) -> SpvResult<(usize, usize)> {
        let a = self
            .ins
            .iter()
            .position(|&s| {
                let x = self.span_words(s);
                (x[0] & 0xffff) == OP_FUNCTION && x.len() >= 3 && x[2] == fid
            })
            .ok_or_else(|| SpvError::InvalidShape(format!("function %{fid} not found")))?;
        let e = self.ins[a..]
            .iter()
            .position(|&s| (self.words[s.off as usize] & 0xffff) == OP_FUNCTION_END)
            .map(|rel| a + rel)
            .ok_or_else(|| SpvError::Malformed(format!("function %{fid} missing OpFunctionEnd")))?;
        Ok((a, e))
    }

    /// Append global variable IDs to `OpEntryPoint` and update `self.entry`.
    pub fn append_entry_interface(&mut self, extra_vars: &[u32]) -> SpvResult<()> {
        if extra_vars.is_empty() {
            return Ok(());
        }
        let ep_idx = self
            .ins
            .iter()
            .position(|&s| (self.words[s.off as usize] & 0xffff) == OP_ENTRY_POINT)
            .ok_or_else(|| SpvError::InvalidShape("module has no OpEntryPoint".to_owned()))?;
        let mut ep = self.ins_words(ep_idx).to_vec();
        ep.extend_from_slice(extra_vars);
        ep[0] = op_word(ep.len(), OP_ENTRY_POINT);
        let new_span = self.push_words(&ep);
        self.ins[ep_idx] = new_span;
        self.entry = Some(new_span);
        Ok(())
    }

    /// Filter `self.ins` in place using each instruction's word slice (avoids borrow conflicts).
    pub fn retain_ins(&mut self, mut pred: impl FnMut(&[u32]) -> bool) {
        let words = &self.words;
        self.ins
            .retain(|&sp| pred(&words[sp.off as usize..(sp.off + sp.len) as usize]));
    }

    /// Return integer constant value if `ident` is an `OpConstant` of an `OpTypeInt`.
    pub fn const_int(&self, ident: u32) -> Option<u32> {
        let (ty, vals) = self.consts.get(&ident)?;
        if self.int_type(*ty).is_some() {
            vals.first().copied()
        } else {
            None
        }
    }
}
