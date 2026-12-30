// SPDX-License-Identifier: MIT
//! Core SPIR-V module container, instruction pool, deterministic type/constant deduplication,
//! deferred label/variable ID binding, and binary word/byte serialization.
//!
//! Ported 1:1 from `Spv.Generator/{Module,Instruction,LiteralInteger,LiteralString,TypeDeclarationKey,ConstantKey}.cs`.
//! Includes Polar `nxnative:` marker `NX-194` (`declare_spec_constant_false`) and SPIR-V 1.4
//! `global_variables()` interface exposure for `SPV_EXT_mesh_shader`.

use std::collections::BTreeMap;

use polar_xlate_ir::{XlateError, XlateResult};

use super::legacy::encode_spv_string;
use super::spec::{
    AddressingModel, Capability, ExecutionMode, ExecutionModel, MemoryModel, Op, SPV_MAGIC,
};

/// Result `<id>` assigned to a SPIR-V instruction (`Instruction.Id`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct SpvId(pub u32);

impl SpvId {
    /// Sentinel representing an unbound ID (`Instruction.InvalidId = uint.MaxValue`).
    pub const INVALID: Self = Self(u32::MAX);

    #[inline]
    pub const fn is_valid(self) -> bool {
        self.0 != u32::MAX
    }

    #[inline]
    pub const fn raw(self) -> u32 {
        self.0
    }
}

impl Default for SpvId {
    #[inline]
    fn default() -> Self {
        Self::INVALID
    }
}

/// Dense handle into [`ModuleBuilder`]'s instruction table.
///
/// Allows forward-referenced instructions (such as `OpLabel` and `OpVariable`) to be passed
/// as operands before their final [`SpvId`] is assigned via `add_label` / `add_local_variable` /
/// `add_global_variable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct InstHandle(pub u32);

impl InstHandle {
    pub const NONE: Self = Self(u32::MAX);

    #[inline]
    pub const fn is_some(self) -> bool {
        self.0 != u32::MAX
    }

    #[inline]
    pub const fn is_none(self) -> bool {
        self.0 == u32::MAX
    }

    #[inline]
    pub const fn index(self) -> Option<usize> {
        if self.0 == u32::MAX {
            None
        } else {
            Some(self.0 as usize)
        }
    }
}

impl Default for InstHandle {
    #[inline]
    fn default() -> Self {
        Self::NONE
    }
}

/// Typed SPIR-V instruction operand with bit-pattern equality/ordering (`IOperand` / `LiteralInteger` / `LiteralString`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SpvOperand {
    /// Reference to another instruction in the same [`ModuleBuilder`].
    Ref(InstHandle),
    /// 32-bit unsigned integer or enum/bitmask literal.
    U32(u32),
    /// 32-bit signed integer literal (kept distinct from `U32` in constant keys, matching `LiteralInteger.cs`).
    I32(i32),
    /// 64-bit unsigned integer literal (2 SPIR-V words, little-endian).
    U64(u64),
    /// 64-bit signed integer literal (2 SPIR-V words, little-endian).
    I64(i64),
    /// 32-bit IEEE 754 float stored as raw bits (distinguishes `-0.0` vs `+0.0` and exact NaN payloads).
    F32(u32),
    /// 64-bit IEEE 754 float stored as raw bits (2 SPIR-V words, little-endian).
    F64(u64),
    /// Null-terminated 4-byte-padded UTF-8/ASCII literal string.
    Str(String),
}

impl SpvOperand {
    #[inline]
    pub fn f32(value: f32) -> Self {
        Self::F32(value.to_bits())
    }

    #[inline]
    pub fn f64(value: f64) -> Self {
        Self::F64(value.to_bits())
    }

    #[inline]
    pub fn bool_as_i32(value: bool) -> Self {
        Self::I32(i32::from(value))
    }

    #[inline]
    pub fn word_count(&self) -> usize {
        match self {
            Self::Ref(_) | Self::U32(_) | Self::I32(_) | Self::F32(_) => 1,
            Self::U64(_) | Self::I64(_) | Self::F64(_) => 2,
            Self::Str(s) => (s.len() / 4) + 1,
        }
    }
}

/// One encoded SPIR-V instruction stored inside [`ModuleBuilder`] (`Spv.Generator/Instruction.cs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpvInst {
    pub opcode: Op,
    pub id: SpvId,
    pub result_type: Option<InstHandle>,
    pub operands: Vec<SpvOperand>,
}

impl SpvInst {
    pub fn new(
        opcode: Op,
        id: SpvId,
        result_type: Option<InstHandle>,
        operands: Vec<SpvOperand>,
    ) -> Self {
        Self {
            opcode,
            id,
            result_type,
            operands,
        }
    }
}

/// Deterministic deduplication key for type declarations (`TypeDeclarationKey.cs`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct TypeDeclarationKey {
    opcode: Op,
    operands: Vec<SpvOperand>,
}

/// Deterministic deduplication key for constants (`ConstantKey.cs`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ConstantKey {
    opcode: Op,
    result_type: Option<InstHandle>,
    operands: Vec<SpvOperand>,
}

/// Full SPIR-V binary module builder (`Spv.Generator/Module.cs`).
///
/// Guarantees deterministic output via `BTreeMap` deduplication and insertion-ordered section
/// vectors, with zero `unsafe`, zero `unwrap`/`expect`, and exact SPIR-V logical section layout.
#[derive(Debug, Clone)]
pub struct ModuleBuilder {
    version: u32,
    generator_id: u32,
    bound: u32,

    insts: Vec<SpvInst>,

    capabilities: Vec<Capability>,
    extensions: Vec<String>,
    ext_inst_imports: BTreeMap<String, InstHandle>,
    ext_inst_imports_order: Vec<InstHandle>,
    addressing_model: AddressingModel,
    memory_model: MemoryModel,

    entrypoints: Vec<InstHandle>,
    execution_modes: Vec<InstHandle>,
    debug: Vec<InstHandle>,
    annotations: Vec<InstHandle>,

    type_declarations: BTreeMap<TypeDeclarationKey, InstHandle>,
    type_declarations_list: Vec<InstHandle>,
    globals: Vec<InstHandle>,
    constants: BTreeMap<ConstantKey, InstHandle>,
    constants_list: Vec<InstHandle>,
    function_declarations: Vec<InstHandle>,
    function_definitions: Vec<InstHandle>,
}

impl ModuleBuilder {
    /// Create a new SPIR-V module targeting packed `version` (e.g. `SPV_VERSION_1_3` or `SPV_VERSION_1_4`).
    pub fn new(version: u32) -> Self {
        Self {
            version,
            generator_id: 0,
            bound: 1,
            insts: Vec::new(),
            capabilities: Vec::new(),
            extensions: Vec::new(),
            ext_inst_imports: BTreeMap::new(),
            ext_inst_imports_order: Vec::new(),
            addressing_model: AddressingModel::Logical,
            memory_model: MemoryModel::Simple,
            entrypoints: Vec::new(),
            execution_modes: Vec::new(),
            debug: Vec::new(),
            annotations: Vec::new(),
            type_declarations: BTreeMap::new(),
            type_declarations_list: Vec::new(),
            globals: Vec::new(),
            constants: BTreeMap::new(),
            constants_list: Vec::new(),
            function_declarations: Vec::new(),
            function_definitions: Vec::new(),
        }
    }

    #[inline]
    pub const fn version(&self) -> u32 {
        self.version
    }

    #[inline]
    pub const fn bound(&self) -> u32 {
        self.bound
    }

    /// Return current capacity of the instruction buffer for memory-budget tests.
    #[inline]
    pub fn insts_capacity(&self) -> usize {
        self.insts.capacity()
    }

    /// Reset every header field, section vector, and deduplication map so this builder can be
    /// reused across shaders without leaking state, shrinking oversized buffers above `max_insts`.
    pub fn reset_capped(&mut self, version: u32, max_insts: usize) {
        self.version = version;
        self.generator_id = 0;
        self.bound = 1;
        self.addressing_model = AddressingModel::Logical;
        self.memory_model = MemoryModel::Simple;

        self.insts.clear();
        self.capabilities.clear();
        self.extensions.clear();
        self.ext_inst_imports.clear();
        self.ext_inst_imports_order.clear();
        self.entrypoints.clear();
        self.execution_modes.clear();
        self.debug.clear();
        self.annotations.clear();
        self.type_declarations.clear();
        self.type_declarations_list.clear();
        self.globals.clear();
        self.constants.clear();
        self.constants_list.clear();
        self.function_declarations.clear();
        self.function_definitions.clear();

        if self.insts.capacity() > max_insts {
            self.insts.shrink_to(max_insts);
        }
        let section_cap = (max_insts / 4).max(1_024);
        if self.annotations.capacity() > section_cap {
            self.annotations.shrink_to(section_cap);
        }
        if self.debug.capacity() > section_cap {
            self.debug.shrink_to(section_cap);
        }
        if self.globals.capacity() > section_cap {
            self.globals.shrink_to(section_cap);
        }
        if self.type_declarations_list.capacity() > section_cap {
            self.type_declarations_list.shrink_to(section_cap);
        }
        if self.constants_list.capacity() > section_cap {
            self.constants_list.shrink_to(section_cap);
        }
    }

    /// Look up an instruction slot by handle.
    #[inline]
    pub fn inst(&self, handle: InstHandle) -> Option<&SpvInst> {
        handle.index().and_then(|i| self.insts.get(i))
    }

    /// Look up the opcode of an instruction handle.
    #[inline]
    pub fn opcode(&self, handle: InstHandle) -> Option<Op> {
        self.inst(handle).map(|i| i.opcode)
    }

    /// Look up the currently bound [`SpvId`] of an instruction handle.
    #[inline]
    pub fn id_of(&self, handle: InstHandle) -> SpvId {
        self.inst(handle).map_or(SpvId::INVALID, |i| i.id)
    }

    /// All global variables added via [`Self::add_global_variable`] (`Module.GlobalVariables`).
    ///
    /// Used by SPIR-V 1.4 (`SPV_EXT_mesh_shader`) entry points which must list every referenced
    /// global variable in `OpEntryPoint`.
    #[inline]
    pub fn global_variables(&self) -> &[InstHandle] {
        &self.globals
    }

    #[inline]
    pub(crate) fn next_id(&mut self) -> SpvId {
        let id = SpvId(self.bound);
        self.bound += 1;
        id
    }

    pub(crate) fn alloc_inst(
        &mut self,
        opcode: Op,
        id: SpvId,
        result_type: Option<InstHandle>,
        operands: Vec<SpvOperand>,
    ) -> InstHandle {
        let handle = InstHandle(self.insts.len() as u32);
        self.insts
            .push(SpvInst::new(opcode, id, result_type, operands));
        handle
    }

    /// Append a capability to Section 1 (`Module.AddCapability`).
    pub fn add_capability(&mut self, capability: Capability) {
        self.capabilities.push(capability);
    }

    /// Append an extension string to Section 2 (`Module.AddExtension`).
    pub fn add_extension(&mut self, extension: impl Into<String>) {
        self.extensions.push(extension.into());
    }

    /// Import (or reuse) an extended instruction set in Section 3 (`Module.AddExtInstImport`).
    pub fn add_ext_inst_import(&mut self, import: &str) -> InstHandle {
        if let Some(&existing) = self.ext_inst_imports.get(import) {
            return existing;
        }
        let id = self.next_id();
        let handle = self.alloc_inst(
            Op::ExtInstImport,
            id,
            None,
            vec![SpvOperand::Str(import.to_owned())],
        );
        self.ext_inst_imports.insert(import.to_owned(), handle);
        self.ext_inst_imports_order.push(handle);
        handle
    }

    /// Set the addressing and memory models for Section 4 (`Module.SetMemoryModel`).
    pub fn set_memory_model(
        &mut self,
        addressing_model: AddressingModel,
        memory_model: MemoryModel,
    ) {
        self.addressing_model = addressing_model;
        self.memory_model = memory_model;
    }

    /// Declare an entry point in Section 5 (`Module.AddEntryPoint`).
    pub fn add_entry_point(
        &mut self,
        execution_model: ExecutionModel,
        function: InstHandle,
        name: &str,
        interfaces: &[InstHandle],
    ) {
        let mut operands = Vec::with_capacity(3 + interfaces.len());
        operands.push(SpvOperand::U32(execution_model as u32));
        operands.push(SpvOperand::Ref(function));
        operands.push(SpvOperand::Str(name.to_owned()));
        for &iface in interfaces {
            operands.push(SpvOperand::Ref(iface));
        }
        let handle = self.alloc_inst(Op::EntryPoint, SpvId::INVALID, None, operands);
        self.entrypoints.push(handle);
    }

    /// Declare an execution mode in Section 6 (`Module.AddExecutionMode`).
    pub fn add_execution_mode(
        &mut self,
        function: InstHandle,
        mode: ExecutionMode,
        parameters: &[SpvOperand],
    ) {
        let mut operands = Vec::with_capacity(2 + parameters.len());
        operands.push(SpvOperand::Ref(function));
        operands.push(SpvOperand::U32(mode as u32));
        operands.extend_from_slice(parameters);
        let handle = self.alloc_inst(Op::ExecutionMode, SpvId::INVALID, None, operands);
        self.execution_modes.push(handle);
    }

    pub(crate) fn add_debug(&mut self, opcode: Op, operands: Vec<SpvOperand>) -> InstHandle {
        let handle = self.alloc_inst(opcode, SpvId::INVALID, None, operands);
        self.debug.push(handle);
        handle
    }

    pub(crate) fn add_annotation(&mut self, opcode: Op, operands: Vec<SpvOperand>) -> InstHandle {
        let handle = self.alloc_inst(opcode, SpvId::INVALID, None, operands);
        self.annotations.push(handle);
        handle
    }

    pub(crate) fn add_type_declaration(
        &mut self,
        opcode: Op,
        result_type: Option<InstHandle>,
        operands: Vec<SpvOperand>,
        force_id_allocation: bool,
    ) -> InstHandle {
        let key = TypeDeclarationKey {
            opcode,
            operands: operands.clone(),
        };

        if !force_id_allocation {
            if let Some(&existing) = self.type_declarations.get(&key) {
                return existing;
            }
        }

        let id = self.next_id();
        let handle = self.alloc_inst(opcode, id, result_type, operands);
        self.type_declarations.insert(key, handle);
        self.type_declarations_list.push(handle);
        handle
    }

    /// Polar `nxnative` (`NX-194`): declare a bool `OpSpecConstantFalse` among the module-level
    /// declarations (ordered after preceding types), rather than inside the active function body
    /// (`Module.DeclareSpecConstantFalse`).
    pub fn declare_spec_constant_false(&mut self, result_type: InstHandle) -> InstHandle {
        self.add_type_declaration(Op::SpecConstantFalse, Some(result_type), Vec::new(), true)
    }

    pub(crate) fn add_constant(
        &mut self,
        opcode: Op,
        result_type: InstHandle,
        operands: Vec<SpvOperand>,
    ) -> InstHandle {
        let key = ConstantKey {
            opcode,
            result_type: Some(result_type),
            operands: operands.clone(),
        };

        if let Some(&existing) = self.constants.get(&key) {
            return existing;
        }

        let id = self.next_id();
        let handle = self.alloc_inst(opcode, id, Some(result_type), operands);
        self.constants.insert(key, handle);
        self.constants_list.push(handle);
        handle
    }

    /// Emit an instruction with a fresh result ID into Section 11 (function definitions).
    pub(crate) fn emit_value_inst(
        &mut self,
        opcode: Op,
        result_type: InstHandle,
        operands: Vec<SpvOperand>,
    ) -> InstHandle {
        let id = self.next_id();
        let handle = self.alloc_inst(opcode, id, Some(result_type), operands);
        self.function_definitions.push(handle);
        handle
    }

    /// Emit a void / side-effecting instruction without a result ID into Section 11.
    pub(crate) fn emit_void_inst(&mut self, opcode: Op, operands: Vec<SpvOperand>) -> InstHandle {
        let handle = self.alloc_inst(opcode, SpvId::INVALID, None, operands);
        self.function_definitions.push(handle);
        handle
    }

    /// Append a previously declared `OpFunction` instruction to Section 11 (`Module.AddFunction`).
    pub fn add_function(&mut self, function: InstHandle) -> XlateResult<()> {
        let slot = function
            .index()
            .and_then(|i| self.insts.get(i))
            .ok_or_else(|| {
                XlateError::Internal(format!("Invalid SPIR-V function handle {function:?}."))
            })?;
        if slot.opcode != Op::Function {
            return Err(XlateError::Internal(format!(
                "add_function called on non-Function instruction {:?}.",
                slot.opcode
            )));
        }
        self.function_definitions.push(function);
        Ok(())
    }

    /// Allocate a deferred `OpLabel` without assigning its ID or placing it yet (`Module.Label`).
    pub fn new_label(&mut self) -> InstHandle {
        self.alloc_inst(Op::Label, SpvId::INVALID, None, Vec::new())
    }

    /// Bind an `OpLabel` handle to a fresh ID and append it to the current function body
    /// (`Module.AddLabel`).
    pub fn add_label(&mut self, label: InstHandle) -> XlateResult<()> {
        let id = self.next_id();
        let slot = label
            .index()
            .and_then(|i| self.insts.get_mut(i))
            .ok_or_else(|| {
                XlateError::Internal(format!("Invalid SPIR-V label handle {label:?}."))
            })?;
        if slot.opcode != Op::Label {
            return Err(XlateError::Internal(format!(
                "add_label called on non-Label instruction {:?}.",
                slot.opcode
            )));
        }
        slot.id = id;
        self.function_definitions.push(label);
        Ok(())
    }

    /// Bind a deferred `OpVariable` handle to a fresh ID and append it to the current function body
    /// (`Module.AddLocalVariable`).
    pub fn add_local_variable(&mut self, variable: InstHandle) -> XlateResult<()> {
        let id = self.next_id();
        let slot = variable
            .index()
            .and_then(|i| self.insts.get_mut(i))
            .ok_or_else(|| {
                XlateError::Internal(format!("Invalid SPIR-V variable handle {variable:?}."))
            })?;
        if slot.opcode != Op::Variable {
            return Err(XlateError::Internal(format!(
                "add_local_variable called on non-Variable instruction {:?}.",
                slot.opcode
            )));
        }
        slot.id = id;
        self.function_definitions.push(variable);
        Ok(())
    }

    /// Bind a deferred `OpVariable` handle to a fresh ID and append it to the module globals
    /// (`Module.AddGlobalVariable`).
    pub fn add_global_variable(&mut self, variable: InstHandle) -> XlateResult<()> {
        let id = self.next_id();
        let slot = variable
            .index()
            .and_then(|i| self.insts.get_mut(i))
            .ok_or_else(|| {
                XlateError::Internal(format!("Invalid SPIR-V variable handle {variable:?}."))
            })?;
        if slot.opcode != Op::Variable {
            return Err(XlateError::Internal(format!(
                "add_global_variable called on non-Variable instruction {:?}.",
                slot.opcode
            )));
        }
        slot.id = id;
        self.globals.push(variable);
        Ok(())
    }

    /// Append an `OpExtInst` instruction to Section 11 (`Module.ExtInst`).
    pub fn ext_inst(
        &mut self,
        result_type: InstHandle,
        set: InstHandle,
        instruction: u32,
        parameters: &[SpvOperand],
    ) -> InstHandle {
        let mut operands = Vec::with_capacity(2 + parameters.len());
        operands.push(SpvOperand::Ref(set));
        operands.push(SpvOperand::U32(instruction));
        operands.extend_from_slice(parameters);
        self.emit_value_inst(Op::ExtInst, result_type, operands)
    }

    fn resolve_id(&self, handle: InstHandle) -> XlateResult<u32> {
        let inst = self.inst(handle).ok_or_else(|| {
            XlateError::Internal(format!("Invalid SPIR-V instruction handle {handle:?}."))
        })?;
        if !inst.id.is_valid() {
            let hint = match inst.opcode {
                Op::Variable => "add_local_variable or add_global_variable",
                Op::Label => "add_label",
                _ => "module binding",
            };
            return Err(XlateError::Internal(format!(
                "SPIR-V instruction {:?} ({handle:?}) was never bound via {hint}.",
                inst.opcode
            )));
        }
        Ok(inst.id.0)
    }

    fn write_inst_words(&self, inst: &SpvInst, out: &mut Vec<u32>) -> XlateResult<()> {
        let mut word_count: usize = 1;
        if inst.result_type.is_some() {
            word_count += 1;
        }
        if inst.id.is_valid() {
            word_count += 1;
        }
        for op in &inst.operands {
            word_count += op.word_count();
        }
        if word_count > u16::MAX as usize {
            return Err(XlateError::Internal(format!(
                "SPIR-V instruction {:?} exceeds maximum word count ({word_count}).",
                inst.opcode
            )));
        }

        out.push(((word_count as u32) << 16) | u32::from(inst.opcode as u16));
        if let Some(rt) = inst.result_type {
            out.push(self.resolve_id(rt)?);
        }
        if inst.id.is_valid() {
            out.push(inst.id.0);
        }
        for op in &inst.operands {
            match op {
                SpvOperand::Ref(h) => out.push(self.resolve_id(*h)?),
                SpvOperand::U32(v) => out.push(*v),
                SpvOperand::I32(v) => out.push(*v as u32),
                SpvOperand::F32(bits) => out.push(*bits),
                SpvOperand::U64(v) => {
                    out.push(*v as u32);
                    out.push((*v >> 32) as u32);
                }
                SpvOperand::I64(v) => {
                    let bits = *v as u64;
                    out.push(bits as u32);
                    out.push((bits >> 32) as u32);
                }
                SpvOperand::F64(bits) => {
                    out.push(*bits as u32);
                    out.push((*bits >> 32) as u32);
                }
                SpvOperand::Str(s) => out.extend_from_slice(&encode_spv_string(s)),
            }
        }
        Ok(())
    }

    fn write_handle_words(&self, handle: InstHandle, out: &mut Vec<u32>) -> XlateResult<()> {
        let inst = self.inst(handle).ok_or_else(|| {
            XlateError::Internal(format!("Invalid SPIR-V instruction handle {handle:?}."))
        })?;
        self.write_inst_words(inst, out)
    }

    /// Serialize the module into a SPIR-V little-endian 32-bit word stream (`Module.Generate`).
    pub fn generate_words(&self) -> XlateResult<Vec<u32>> {
        let mut words = Vec::with_capacity(256 + self.function_definitions.len() * 6);

        // Header
        words.push(SPV_MAGIC);
        words.push(self.version);
        words.push(self.generator_id);
        words.push(self.bound);
        words.push(0);

        // 1. Capabilities
        for &cap in &self.capabilities {
            words.push((2u32 << 16) | u32::from(Op::Capability as u16));
            words.push(cap as u32);
        }

        // 2. Extensions
        for ext in &self.extensions {
            let encoded = encode_spv_string(ext);
            let wc = (1 + encoded.len()) as u32;
            words.push((wc << 16) | u32::from(Op::Extension as u16));
            words.extend_from_slice(&encoded);
        }

        // 3. ExtInstImports
        for &h in &self.ext_inst_imports_order {
            self.write_handle_words(h, &mut words)?;
        }

        // 4. MemoryModel
        words.push((3u32 << 16) | u32::from(Op::MemoryModel as u16));
        words.push(self.addressing_model as u32);
        words.push(self.memory_model as u32);

        // 5. EntryPoints
        for &h in &self.entrypoints {
            self.write_handle_words(h, &mut words)?;
        }

        // 6. ExecutionModes
        for &h in &self.execution_modes {
            self.write_handle_words(h, &mut words)?;
        }

        // 7. Debug
        for &h in &self.debug {
            self.write_handle_words(h, &mut words)?;
        }

        // 8. Annotations
        for &h in &self.annotations {
            self.write_handle_words(h, &mut words)?;
        }

        // 9. Declarations (types, globals, constants) sorted by assigned ID ascending.
        let mut declarations: Vec<(u32, InstHandle)> = Vec::with_capacity(
            self.type_declarations_list.len() + self.globals.len() + self.constants_list.len(),
        );
        for &h in &self.type_declarations_list {
            declarations.push((self.id_of(h).0, h));
        }
        for &h in &self.globals {
            declarations.push((self.id_of(h).0, h));
        }
        for &h in &self.constants_list {
            declarations.push((self.id_of(h).0, h));
        }
        declarations.sort_by_key(|&(id, _)| id);

        for (_, h) in declarations {
            self.write_handle_words(h, &mut words)?;
        }

        // 10. Function declarations
        for &h in &self.function_declarations {
            self.write_handle_words(h, &mut words)?;
        }

        // 11. Function definitions
        for &h in &self.function_definitions {
            self.write_handle_words(h, &mut words)?;
        }

        Ok(words)
    }

    /// Serialize the module into a little-endian SPIR-V byte vector (`Module.Generate`).
    pub fn generate_bytes(&self) -> XlateResult<Vec<u8>> {
        let words = self.generate_words()?;
        let mut bytes = Vec::with_capacity(words.len() * 4);
        for w in words {
            bytes.extend_from_slice(&w.to_le_bytes());
        }
        Ok(bytes)
    }
}
