// SPDX-License-Identifier: MIT
//! Deterministic SPIR-V 1.3 binary module writer (foundation for Stage 7.8 `Spv.Generator`).
//!
//! Organizes emitted instructions into the exact logical sections required by the SPIR-V
//! specification (Capabilities, Extensions, ExtInstImports, MemoryModel, EntryPoints,
//! ExecutionModes, Debug Names, Annotations, Types/Constants/Globals, Functions) and interns
//! types/constants via `BTreeMap` for guaranteed bit-exact determinism.

use std::collections::BTreeMap;

/// SPIR-V magic number (`0x07230203`).
pub const SPV_MAGIC: u32 = 0x0723_0203;
/// SPIR-V 1.3 packed version word matching `CodeGenContext.SpirvVersionPacked`.
pub const SPV_VERSION_1_3: u32 = (1 << 16) | (3 << 8);

/// SPIR-V opcodes used by the writer.
pub mod op {
    pub const NAME: u16 = 5;
    pub const EXTENSION: u16 = 10;
    pub const EXT_INST_IMPORT: u16 = 11;
    pub const EXT_INST: u16 = 12;
    pub const MEMORY_MODEL: u16 = 14;
    pub const ENTRY_POINT: u16 = 15;
    pub const EXECUTION_MODE: u16 = 16;
    pub const CAPABILITY: u16 = 17;
    pub const TYPE_VOID: u16 = 19;
    pub const TYPE_BOOL: u16 = 20;
    pub const TYPE_INT: u16 = 21;
    pub const TYPE_FLOAT: u16 = 22;
    pub const TYPE_VECTOR: u16 = 23;
    pub const TYPE_POINTER: u16 = 32;
    pub const TYPE_FUNCTION: u16 = 33;
    pub const CONSTANT: u16 = 43;
    pub const FUNCTION: u16 = 54;
    pub const FUNCTION_END: u16 = 56;
    pub const VARIABLE: u16 = 59;
    pub const LOAD: u16 = 61;
    pub const STORE: u16 = 62;
    pub const ACCESS_CHAIN: u16 = 65;
    pub const DECORATE: u16 = 71;
    pub const COPY_OBJECT: u16 = 83;
    pub const BITCAST: u16 = 124;
    pub const F_NEGATE: u16 = 127;
    pub const I_ADD: u16 = 128;
    pub const F_ADD: u16 = 129;
    pub const LABEL: u16 = 248;
    pub const RETURN: u16 = 253;
}

/// SPIR-V `Capability` enum values.
pub mod cap {
    pub const SHADER: u32 = 1;
}

/// SPIR-V `AddressingModel` / `MemoryModel` values.
pub mod model {
    pub const ADDRESSING_LOGICAL: u32 = 0;
    pub const MEMORY_GLSL450: u32 = 1;
}

/// SPIR-V `ExecutionModel` values.
pub mod exec_model {
    pub const VERTEX: u32 = 0;
    pub const TESSELLATION_CONTROL: u32 = 1;
    pub const TESSELLATION_EVALUATION: u32 = 2;
    pub const GEOMETRY: u32 = 3;
    pub const FRAGMENT: u32 = 4;
    pub const GL_COMPUTE: u32 = 5;
}

/// SPIR-V `ExecutionMode` values.
pub mod exec_mode {
    pub const ORIGIN_UPPER_LEFT: u32 = 7;
    pub const LOCAL_SIZE: u32 = 17;
}

/// SPIR-V `StorageClass` values.
pub mod storage_class {
    pub const INPUT: u32 = 1;
    pub const OUTPUT: u32 = 3;
    pub const FUNCTION: u32 = 7;
}

/// SPIR-V `Decoration` values.
pub mod decoration {
    pub const BUILT_IN: u32 = 11;
    pub const LOCATION: u32 = 30;
}

/// SPIR-V `BuiltIn` values.
pub mod built_in {
    pub const POSITION: u32 = 0;
    pub const POINT_SIZE: u32 = 1;
    pub const FRAG_DEPTH: u32 = 22;
}

/// GLSL.std.450 extended instruction opcodes.
pub mod glsl_std450 {
    pub const F_ABS: u32 = 4;
    pub const F_CLAMP: u32 = 43;
}

/// Encode a UTF-8 string into null-terminated little-endian SPIR-V literal words.
pub fn encode_spv_string(s: &str) -> Vec<u32> {
    let bytes = s.as_bytes();
    let total_bytes = bytes.len() + 1;
    let word_count = total_bytes.div_ceil(4);
    let mut words = vec![0u32; word_count];
    for (i, &b) in bytes.iter().enumerate() {
        words[i / 4] |= u32::from(b) << ((i % 4) * 8);
    }
    words
}

/// Encode a SPIR-V instruction word stream: `((word_count << 16) | opcode)` followed by operands.
pub fn encode_inst(opcode: u16, operands: &[u32]) -> Vec<u32> {
    let count = (operands.len() + 1) as u32;
    let mut out = Vec::with_capacity(operands.len() + 1);
    out.push((count << 16) | u32::from(opcode));
    out.extend_from_slice(operands);
    out
}

/// Deterministic SPIR-V module builder.
#[derive(Debug)]
pub struct SpvWriter {
    version: u32,
    next_id: u32,

    capabilities: Vec<Vec<u32>>,
    extensions: Vec<Vec<u32>>,
    ext_inst_imports: Vec<Vec<u32>>,
    memory_model: Vec<u32>,
    entry_points: Vec<Vec<u32>>,
    execution_modes: Vec<Vec<u32>>,
    names: Vec<Vec<u32>>,
    annotations: Vec<Vec<u32>>,
    types_consts_globals: Vec<Vec<u32>>,
    functions: Vec<Vec<u32>>,

    // Intern caches (BTreeMap for strict determinism).
    cap_set: BTreeMap<u32, ()>,
    ty_void: Option<u32>,
    ty_bool: Option<u32>,
    ty_int: BTreeMap<(u32, u32), u32>,
    ty_float: BTreeMap<u32, u32>,
    ty_vec: BTreeMap<(u32, u32), u32>,
    ty_ptr: BTreeMap<(u32, u32), u32>,
    ty_fn: BTreeMap<(u32, Vec<u32>), u32>,
    const_u32: BTreeMap<(u32, u32), u32>,
}

impl Default for SpvWriter {
    fn default() -> Self {
        Self::new(SPV_VERSION_1_3)
    }
}

impl SpvWriter {
    pub fn new(version: u32) -> Self {
        Self {
            version,
            next_id: 1,
            capabilities: Vec::new(),
            extensions: Vec::new(),
            ext_inst_imports: Vec::new(),
            memory_model: Vec::new(),
            entry_points: Vec::new(),
            execution_modes: Vec::new(),
            names: Vec::new(),
            annotations: Vec::new(),
            types_consts_globals: Vec::new(),
            functions: Vec::new(),
            cap_set: BTreeMap::new(),
            ty_void: None,
            ty_bool: None,
            ty_int: BTreeMap::new(),
            ty_float: BTreeMap::new(),
            ty_vec: BTreeMap::new(),
            ty_ptr: BTreeMap::new(),
            ty_fn: BTreeMap::new(),
            const_u32: BTreeMap::new(),
        }
    }

    #[inline]
    pub fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn add_capability(&mut self, capability: u32) {
        if self.cap_set.insert(capability, ()).is_none() {
            self.capabilities
                .push(encode_inst(op::CAPABILITY, &[capability]));
        }
    }

    pub fn add_extension(&mut self, name: &str) {
        let words = encode_spv_string(name);
        self.extensions.push(encode_inst(op::EXTENSION, &words));
    }

    pub fn add_ext_inst_import(&mut self, name: &str) -> u32 {
        let id = self.alloc_id();
        let mut ops = vec![id];
        ops.extend(encode_spv_string(name));
        self.ext_inst_imports
            .push(encode_inst(op::EXT_INST_IMPORT, &ops));
        id
    }

    pub fn set_memory_model(&mut self, addressing: u32, memory: u32) {
        self.memory_model = encode_inst(op::MEMORY_MODEL, &[addressing, memory]);
    }

    pub fn add_entry_point(&mut self, model: u32, func_id: u32, name: &str, interface: &[u32]) {
        let mut ops = vec![model, func_id];
        ops.extend(encode_spv_string(name));
        ops.extend_from_slice(interface);
        self.entry_points.push(encode_inst(op::ENTRY_POINT, &ops));
    }

    pub fn add_execution_mode(&mut self, func_id: u32, mode: u32, literals: &[u32]) {
        let mut ops = Vec::with_capacity(2 + literals.len());
        ops.push(func_id);
        ops.push(mode);
        ops.extend_from_slice(literals);
        self.execution_modes
            .push(encode_inst(op::EXECUTION_MODE, &ops));
    }

    pub fn add_name(&mut self, target_id: u32, name: &str) {
        let mut ops = vec![target_id];
        ops.extend(encode_spv_string(name));
        self.names.push(encode_inst(op::NAME, &ops));
    }

    pub fn add_decorate(&mut self, target_id: u32, decoration: u32, literals: &[u32]) {
        let mut ops = Vec::with_capacity(2 + literals.len());
        ops.push(target_id);
        ops.push(decoration);
        ops.extend_from_slice(literals);
        self.annotations.push(encode_inst(op::DECORATE, &ops));
    }

    // ---- Interned types, constants, and globals ----

    pub fn type_void(&mut self) -> u32 {
        if let Some(id) = self.ty_void {
            return id;
        }
        let id = self.alloc_id();
        self.types_consts_globals
            .push(encode_inst(op::TYPE_VOID, &[id]));
        self.ty_void = Some(id);
        id
    }

    pub fn type_bool(&mut self) -> u32 {
        if let Some(id) = self.ty_bool {
            return id;
        }
        let id = self.alloc_id();
        self.types_consts_globals
            .push(encode_inst(op::TYPE_BOOL, &[id]));
        self.ty_bool = Some(id);
        id
    }

    pub fn type_int(&mut self, width: u32, signedness: u32) -> u32 {
        if let Some(&id) = self.ty_int.get(&(width, signedness)) {
            return id;
        }
        let id = self.alloc_id();
        self.types_consts_globals
            .push(encode_inst(op::TYPE_INT, &[id, width, signedness]));
        self.ty_int.insert((width, signedness), id);
        id
    }

    pub fn type_float(&mut self, width: u32) -> u32 {
        if let Some(&id) = self.ty_float.get(&width) {
            return id;
        }
        let id = self.alloc_id();
        self.types_consts_globals
            .push(encode_inst(op::TYPE_FLOAT, &[id, width]));
        self.ty_float.insert(width, id);
        id
    }

    pub fn type_vector(&mut self, component_type: u32, count: u32) -> u32 {
        if let Some(&id) = self.ty_vec.get(&(component_type, count)) {
            return id;
        }
        let id = self.alloc_id();
        self.types_consts_globals
            .push(encode_inst(op::TYPE_VECTOR, &[id, component_type, count]));
        self.ty_vec.insert((component_type, count), id);
        id
    }

    pub fn type_pointer(&mut self, storage_class: u32, pointee_type: u32) -> u32 {
        if let Some(&id) = self.ty_ptr.get(&(storage_class, pointee_type)) {
            return id;
        }
        let id = self.alloc_id();
        self.types_consts_globals.push(encode_inst(
            op::TYPE_POINTER,
            &[id, storage_class, pointee_type],
        ));
        self.ty_ptr.insert((storage_class, pointee_type), id);
        id
    }

    pub fn type_function(&mut self, ret_type: u32, params: &[u32]) -> u32 {
        let key = (ret_type, params.to_vec());
        if let Some(&id) = self.ty_fn.get(&key) {
            return id;
        }
        let id = self.alloc_id();
        let mut ops = Vec::with_capacity(2 + params.len());
        ops.push(id);
        ops.push(ret_type);
        ops.extend_from_slice(params);
        self.types_consts_globals
            .push(encode_inst(op::TYPE_FUNCTION, &ops));
        self.ty_fn.insert(key, id);
        id
    }

    pub fn constant_u32(&mut self, ty_id: u32, bits: u32) -> u32 {
        if let Some(&id) = self.const_u32.get(&(ty_id, bits)) {
            return id;
        }
        let id = self.alloc_id();
        self.types_consts_globals
            .push(encode_inst(op::CONSTANT, &[ty_id, id, bits]));
        self.const_u32.insert((ty_id, bits), id);
        id
    }

    pub fn constant_s32(&mut self, value: i32) -> u32 {
        let ty = self.type_int(32, 1);
        self.constant_u32(ty, value as u32)
    }

    pub fn constant_f32(&mut self, value: f32) -> u32 {
        let ty = self.type_float(32);
        self.constant_u32(ty, value.to_bits())
    }

    pub fn constant_f32_bits(&mut self, bits: u32) -> u32 {
        let ty = self.type_float(32);
        self.constant_u32(ty, bits)
    }

    pub fn global_variable(&mut self, ptr_type: u32, storage_class: u32) -> u32 {
        let id = self.alloc_id();
        self.types_consts_globals
            .push(encode_inst(op::VARIABLE, &[ptr_type, id, storage_class]));
        id
    }

    // ---- Function body emission ----

    pub fn emit_fn_inst(&mut self, opcode: u16, operands: &[u32]) {
        self.functions.push(encode_inst(opcode, operands));
    }

    pub fn begin_function(&mut self, ret_type: u32, fn_type: u32) -> u32 {
        let fn_id = self.alloc_id();
        self.emit_fn_inst(op::FUNCTION, &[ret_type, fn_id, 0, fn_type]);
        fn_id
    }

    pub fn emit_label(&mut self) -> u32 {
        let lbl = self.alloc_id();
        self.emit_fn_inst(op::LABEL, &[lbl]);
        lbl
    }

    pub fn emit_return(&mut self) {
        self.emit_fn_inst(op::RETURN, &[]);
    }

    pub fn end_function(&mut self) {
        self.emit_fn_inst(op::FUNCTION_END, &[]);
    }

    /// Assemble the complete valid SPIR-V binary word stream.
    pub fn finish(self) -> Vec<u32> {
        let mut words = Vec::with_capacity(128);
        words.push(SPV_MAGIC);
        words.push(self.version);
        words.push(0); // generator magic
        words.push(self.next_id);
        words.push(0); // reserved schema

        for inst in self.capabilities {
            words.extend_from_slice(&inst);
        }
        for inst in self.extensions {
            words.extend_from_slice(&inst);
        }
        for inst in self.ext_inst_imports {
            words.extend_from_slice(&inst);
        }
        if !self.memory_model.is_empty() {
            words.extend_from_slice(&self.memory_model);
        }
        for inst in self.entry_points {
            words.extend_from_slice(&inst);
        }
        for inst in self.execution_modes {
            words.extend_from_slice(&inst);
        }
        for inst in self.names {
            words.extend_from_slice(&inst);
        }
        for inst in self.annotations {
            words.extend_from_slice(&inst);
        }
        for inst in self.types_consts_globals {
            words.extend_from_slice(&inst);
        }
        for inst in self.functions {
            words.extend_from_slice(&inst);
        }

        words
    }
}
