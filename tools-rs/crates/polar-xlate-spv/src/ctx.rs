// SPDX-License-Identifier: MIT
//! SPIR-V code generation context, resource declaration handles, and instruction delegates.
//!
//! Ported 1:1 from:
//! - `CodeGen/CodeGenParameters.cs`
//! - `CodeGen/Spirv/CodeGenContext.cs` (including `NX-003`, `NX-004`, SPIR-V 1.4 mesh support)
//! - `CodeGen/Spirv/OperationResult.cs`
//! - `CodeGen/Spirv/SamplerDeclaration.cs`
//! - `CodeGen/Spirv/ImageDeclaration.cs`
//! - `CodeGen/Spirv/SpirvDelegates.cs`

use std::collections::BTreeMap;

use polar_xlate_emit::ShaderDefinitions;
use polar_xlate_ir::ast::{AstNodeKind, AstOperandData, StructuredProgramInfo};
use polar_xlate_ir::{
    ir_consts, AggregateType, AstNodeId, AttributeUsage, FxHashMap, IoDefinition, OperandType,
    SamplerType, SetBindingPair, ShaderLogger, ShaderProperties, TargetApi, XlateError,
    XlateResult,
};
use polar_xlate_opt::HostCapabilities;

use crate::writer::{
    FunctionControlMask, InstHandle, ModuleBuilder, StorageClass, SPV_VERSION_1_3, SPV_VERSION_1_4,
};

/// Result of emitting an AST operation (`OperationResult.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OperationResult {
    pub ty: AggregateType,
    pub value: InstHandle,
}

impl OperationResult {
    pub const INVALID: Self = Self {
        ty: AggregateType::INVALID,
        value: InstHandle::NONE,
    };

    #[inline]
    pub const fn new(ty: AggregateType, value: InstHandle) -> Self {
        Self { ty, value }
    }
}

/// Declared sampled texture or separate sampler resource (`SamplerDeclaration.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SamplerDeclaration {
    pub image_type: InstHandle,
    pub sampled_image_type: InstHandle,
    pub sampled_image_pointer_type: InstHandle,
    pub image: InstHandle,
    pub is_indexed: bool,
    /// Array indexed by a shader-computed value (`array_length > 1 && <= 256`), requiring
    /// `NonUniform` decoration on reads regardless of host capability.
    pub is_shader_indexed: bool,
}

impl SamplerDeclaration {
    pub const SHADER_INDEXED_MAX_LENGTH: i32 = 256;

    #[inline]
    pub const fn new(
        image_type: InstHandle,
        sampled_image_type: InstHandle,
        sampled_image_pointer_type: InstHandle,
        image: InstHandle,
        is_indexed: bool,
        is_shader_indexed: bool,
    ) -> Self {
        Self {
            image_type,
            sampled_image_type,
            sampled_image_pointer_type,
            image,
            is_indexed,
            is_shader_indexed,
        }
    }
}

/// Declared storage image resource (`ImageDeclaration.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageDeclaration {
    pub image_type: InstHandle,
    pub image_pointer_type: InstHandle,
    pub image: InstHandle,
    pub is_indexed: bool,
}

impl ImageDeclaration {
    #[inline]
    pub const fn new(
        image_type: InstHandle,
        image_pointer_type: InstHandle,
        image: InstHandle,
        is_indexed: bool,
    ) -> Self {
        Self {
            image_type,
            image_pointer_type,
            image,
            is_indexed,
        }
    }
}

/// Immutable/borrowed inputs for SPIR-V code generation (`CodeGenParameters.cs`).
pub struct CodeGenParameters<'a> {
    pub attribute_usage: &'a AttributeUsage,
    pub definitions: &'a ShaderDefinitions,
    pub properties: &'a ShaderProperties,
    pub host_capabilities: HostCapabilities,
    pub logger: &'a mut dyn ShaderLogger,
    pub target_api: TargetApi,
}

/// Function pointer types mirroring `SpirvDelegates.cs`.
pub type UnaryOpFn = fn(&mut ModuleBuilder, InstHandle, InstHandle) -> InstHandle;
pub type BinaryOpFn = fn(&mut ModuleBuilder, InstHandle, InstHandle, InstHandle) -> InstHandle;
pub type TernaryOpFn =
    fn(&mut ModuleBuilder, InstHandle, InstHandle, InstHandle, InstHandle) -> InstHandle;
pub type QuaternaryOpFn = fn(
    &mut ModuleBuilder,
    InstHandle,
    InstHandle,
    InstHandle,
    InstHandle,
    InstHandle,
) -> InstHandle;

/// Static dispatch table of SPIR-V instruction builders (`SpirvDelegates.cs`).
#[derive(Debug, Clone, Copy)]
pub struct SpirvDelegates {
    // Unary
    pub glsl_f_abs: UnaryOpFn,
    pub glsl_s_abs: UnaryOpFn,
    pub glsl_ceil: UnaryOpFn,
    pub glsl_cos: UnaryOpFn,
    pub glsl_exp2: UnaryOpFn,
    pub glsl_floor: UnaryOpFn,
    pub glsl_log2: UnaryOpFn,
    pub f_negate: UnaryOpFn,
    pub s_negate: UnaryOpFn,
    pub glsl_inverse_sqrt: UnaryOpFn,
    pub glsl_round_even: UnaryOpFn,
    pub glsl_sin: UnaryOpFn,
    pub glsl_tanh: UnaryOpFn,
    pub glsl_sqrt: UnaryOpFn,
    pub glsl_trunc: UnaryOpFn,

    // UnaryBool
    pub logical_not: UnaryOpFn,

    // UnaryFP32
    pub d_pdx: UnaryOpFn,
    pub d_pdy: UnaryOpFn,

    // UnaryS32
    pub bit_count: UnaryOpFn,
    pub bit_reverse: UnaryOpFn,
    pub not: UnaryOpFn,

    // Compare
    pub f_ord_equal: BinaryOpFn,
    pub i_equal: BinaryOpFn,
    pub f_ord_greater_than: BinaryOpFn,
    pub s_greater_than: BinaryOpFn,
    pub f_ord_greater_than_equal: BinaryOpFn,
    pub s_greater_than_equal: BinaryOpFn,
    pub f_ord_less_than: BinaryOpFn,
    pub s_less_than: BinaryOpFn,
    pub f_ord_less_than_equal: BinaryOpFn,
    pub s_less_than_equal: BinaryOpFn,
    pub f_ord_not_equal: BinaryOpFn,
    pub i_not_equal: BinaryOpFn,

    // CompareU32
    pub u_greater_than_equal: BinaryOpFn,
    pub u_greater_than: BinaryOpFn,
    pub u_less_than_equal: BinaryOpFn,
    pub u_less_than: BinaryOpFn,

    // Binary
    pub f_add: BinaryOpFn,
    pub i_add: BinaryOpFn,
    pub f_div: BinaryOpFn,
    pub s_div: BinaryOpFn,
    pub glsl_f_max: BinaryOpFn,
    pub glsl_s_max: BinaryOpFn,
    pub glsl_f_min: BinaryOpFn,
    pub glsl_s_min: BinaryOpFn,
    pub f_mod: BinaryOpFn,
    pub f_mul: BinaryOpFn,
    pub i_mul: BinaryOpFn,
    pub f_sub: BinaryOpFn,
    pub i_sub: BinaryOpFn,

    // BinaryBool
    pub logical_and: BinaryOpFn,
    pub logical_not_equal: BinaryOpFn,
    pub logical_or: BinaryOpFn,

    // BinaryS32
    pub bitwise_and: BinaryOpFn,
    pub bitwise_xor: BinaryOpFn,
    pub bitwise_or: BinaryOpFn,
    pub shift_left_logical: BinaryOpFn,
    pub shift_right_arithmetic: BinaryOpFn,
    pub shift_right_logical: BinaryOpFn,

    // BinaryU32
    pub glsl_u_max: BinaryOpFn,
    pub glsl_u_min: BinaryOpFn,

    // AtomicMemoryBinary
    pub atomic_i_add: QuaternaryOpFn,
    pub atomic_and: QuaternaryOpFn,
    pub atomic_s_min: QuaternaryOpFn,
    pub atomic_u_min: QuaternaryOpFn,
    pub atomic_s_max: QuaternaryOpFn,
    pub atomic_u_max: QuaternaryOpFn,
    pub atomic_or: QuaternaryOpFn,
    pub atomic_exchange: QuaternaryOpFn,
    pub atomic_xor: QuaternaryOpFn,

    // Ternary
    pub glsl_f_clamp: TernaryOpFn,
    pub glsl_s_clamp: TernaryOpFn,
    pub glsl_fma: TernaryOpFn,

    // TernaryS32
    pub bit_field_s_extract: TernaryOpFn,
    pub bit_field_u_extract: TernaryOpFn,

    // TernaryU32
    pub glsl_u_clamp: TernaryOpFn,

    // QuaternaryS32
    pub bit_field_insert: QuaternaryOpFn,
}

impl SpirvDelegates {
    pub const INSTANCE: Self = Self {
        glsl_f_abs: ModuleBuilder::glsl_f_abs,
        glsl_s_abs: ModuleBuilder::glsl_s_abs,
        glsl_ceil: ModuleBuilder::glsl_ceil,
        glsl_cos: ModuleBuilder::glsl_cos,
        glsl_exp2: ModuleBuilder::glsl_exp2,
        glsl_floor: ModuleBuilder::glsl_floor,
        glsl_log2: ModuleBuilder::glsl_log2,
        f_negate: ModuleBuilder::f_negate,
        s_negate: ModuleBuilder::s_negate,
        glsl_inverse_sqrt: ModuleBuilder::glsl_inverse_sqrt,
        glsl_round_even: ModuleBuilder::glsl_round_even,
        glsl_sin: ModuleBuilder::glsl_sin,
        glsl_tanh: ModuleBuilder::glsl_tanh,
        glsl_sqrt: ModuleBuilder::glsl_sqrt,
        glsl_trunc: ModuleBuilder::glsl_trunc,

        logical_not: ModuleBuilder::logical_not,

        d_pdx: ModuleBuilder::d_pdx,
        d_pdy: ModuleBuilder::d_pdy,

        bit_count: ModuleBuilder::bit_count,
        bit_reverse: ModuleBuilder::bit_reverse,
        not: ModuleBuilder::not,

        f_ord_equal: ModuleBuilder::f_ord_equal,
        i_equal: ModuleBuilder::i_equal,
        f_ord_greater_than: ModuleBuilder::f_ord_greater_than,
        s_greater_than: ModuleBuilder::s_greater_than,
        f_ord_greater_than_equal: ModuleBuilder::f_ord_greater_than_equal,
        s_greater_than_equal: ModuleBuilder::s_greater_than_equal,
        f_ord_less_than: ModuleBuilder::f_ord_less_than,
        s_less_than: ModuleBuilder::s_less_than,
        f_ord_less_than_equal: ModuleBuilder::f_ord_less_than_equal,
        s_less_than_equal: ModuleBuilder::s_less_than_equal,
        f_ord_not_equal: ModuleBuilder::f_ord_not_equal,
        i_not_equal: ModuleBuilder::i_not_equal,

        u_greater_than_equal: ModuleBuilder::u_greater_than_equal,
        u_greater_than: ModuleBuilder::u_greater_than,
        u_less_than_equal: ModuleBuilder::u_less_than_equal,
        u_less_than: ModuleBuilder::u_less_than,

        f_add: ModuleBuilder::f_add,
        i_add: ModuleBuilder::i_add,
        f_div: ModuleBuilder::f_div,
        s_div: ModuleBuilder::s_div,
        glsl_f_max: ModuleBuilder::glsl_f_max,
        glsl_s_max: ModuleBuilder::glsl_s_max,
        glsl_f_min: ModuleBuilder::glsl_f_min,
        glsl_s_min: ModuleBuilder::glsl_s_min,
        f_mod: ModuleBuilder::f_mod,
        f_mul: ModuleBuilder::f_mul,
        i_mul: ModuleBuilder::i_mul,
        f_sub: ModuleBuilder::f_sub,
        i_sub: ModuleBuilder::i_sub,

        logical_and: ModuleBuilder::logical_and,
        logical_not_equal: ModuleBuilder::logical_not_equal,
        logical_or: ModuleBuilder::logical_or,

        bitwise_and: ModuleBuilder::bitwise_and,
        bitwise_xor: ModuleBuilder::bitwise_xor,
        bitwise_or: ModuleBuilder::bitwise_or,
        shift_left_logical: ModuleBuilder::shift_left_logical,
        shift_right_arithmetic: ModuleBuilder::shift_right_arithmetic,
        shift_right_logical: ModuleBuilder::shift_right_logical,

        glsl_u_max: ModuleBuilder::glsl_u_max,
        glsl_u_min: ModuleBuilder::glsl_u_min,

        atomic_i_add: ModuleBuilder::atomic_i_add,
        atomic_and: ModuleBuilder::atomic_and,
        atomic_s_min: ModuleBuilder::atomic_s_min,
        atomic_u_min: ModuleBuilder::atomic_u_min,
        atomic_s_max: ModuleBuilder::atomic_s_max,
        atomic_u_max: ModuleBuilder::atomic_u_max,
        atomic_or: ModuleBuilder::atomic_or,
        atomic_exchange: ModuleBuilder::atomic_exchange,
        atomic_xor: ModuleBuilder::atomic_xor,

        glsl_f_clamp: ModuleBuilder::glsl_f_clamp,
        glsl_s_clamp: ModuleBuilder::glsl_s_clamp,
        glsl_fma: ModuleBuilder::glsl_fma,

        bit_field_s_extract: ModuleBuilder::bit_field_s_extract,
        bit_field_u_extract: ModuleBuilder::bit_field_u_extract,

        glsl_u_clamp: ModuleBuilder::glsl_u_clamp,

        bit_field_insert: ModuleBuilder::bit_field_insert,
    };
}

#[derive(Debug, Default)]
struct BlockState {
    entry_count: usize,
    labels: Vec<InstHandle>,
}

impl BlockState {
    fn get_label(&mut self, module: &mut ModuleBuilder, index: usize) -> InstHandle {
        while index >= self.labels.len() {
            self.labels.push(module.new_label());
        }
        self.labels[index]
    }

    fn get_next_label(&mut self, module: &mut ModuleBuilder) -> InstHandle {
        let idx = self.entry_count;
        self.get_label(module, idx)
    }

    fn get_next_label_auto_increment(&mut self, module: &mut ModuleBuilder) -> InstHandle {
        let idx = self.entry_count;
        self.entry_count += 1;
        self.get_label(module, idx)
    }
}

/// Mutable SPIR-V code generation context (`CodeGenContext.cs`).
pub struct CodeGenContext<'a> {
    pub module: ModuleBuilder,

    pub info: &'a StructuredProgramInfo,
    pub attribute_usage: &'a AttributeUsage,
    pub definitions: &'a ShaderDefinitions,
    pub properties: &'a ShaderProperties,
    pub host_capabilities: HostCapabilities,
    pub logger: &'a mut dyn ShaderLogger,
    pub target_api: TargetApi,

    pub constant_buffers: BTreeMap<i32, InstHandle>,
    pub storage_buffers: BTreeMap<i32, InstHandle>,

    pub local_memories: BTreeMap<i32, InstHandle>,
    pub shared_memories: BTreeMap<i32, InstHandle>,

    pub samplers_types: BTreeMap<SetBindingPair, SamplerType>,
    pub samplers: BTreeMap<SetBindingPair, SamplerDeclaration>,
    pub images: BTreeMap<SetBindingPair, ImageDeclaration>,

    pub inputs: BTreeMap<IoDefinition, InstHandle>,
    pub outputs: BTreeMap<IoDefinition, InstHandle>,
    pub inputs_per_patch: BTreeMap<IoDefinition, InstHandle>,
    pub outputs_per_patch: BTreeMap<IoDefinition, InstHandle>,

    /// Polar `nxnative` (`NX-003`): individually decorated Input vec4 variables for indexed
    /// fragment inputs, read directly or via `OpSwitch` without a local array.
    pub indexed_fragment_inputs: Vec<InstHandle>,
    pub indexed_fragment_input_elem_type: InstHandle,
    pub indexed_fragment_input_scalar_type: AggregateType,

    pub current_function_index: Option<usize>,

    /// Polar `nxnative` (`NX-004`): Private word holding this workgroup's slice base in the
    /// shared-memory spill storage buffer, and extra entry-point interface globals (`NumWorkgroups`).
    pub shared_spill_base: InstHandle,
    pub extra_interface: Vec<InstHandle>,

    locals: FxHashMap<AstNodeId, InstHandle>,
    func_args: FxHashMap<i32, InstHandle>,
    functions: FxHashMap<i32, (usize, InstHandle)>,
    labels: FxHashMap<AstNodeId, BlockState>,

    pub loop_targets: FxHashMap<AstNodeId, (InstHandle, InstHandle)>,
    pub current_block: AstNodeId,

    pub is_main_function: bool,
    pub may_have_returned: bool,
    pub was_non_uniform_access_declared: bool,

    /// Polar `nxnative`: Switch 2 mesh program helper function `(word, value)` writing per-vertex /
    /// per-primitive planes straight into mesh outputs (body emitted by `SpirvMeshEntry`).
    mesh_plane_store: Option<InstHandle>,
}

impl<'a> CodeGenContext<'a> {
    pub fn new(info: &'a StructuredProgramInfo, params: CodeGenParameters<'a>) -> Self {
        let version = if params.properties.mesh.is_some() {
            SPV_VERSION_1_4
        } else {
            SPV_VERSION_1_3
        };
        Self::new_with_module(ModuleBuilder::new(version), info, params)
    }

    /// Construct a code generation context reusing a pre-reset [`ModuleBuilder`].
    pub fn new_with_module(
        module: ModuleBuilder,
        info: &'a StructuredProgramInfo,
        params: CodeGenParameters<'a>,
    ) -> Self {
        Self {
            module,
            info,
            attribute_usage: params.attribute_usage,
            definitions: params.definitions,
            properties: params.properties,
            host_capabilities: params.host_capabilities,
            logger: params.logger,
            target_api: params.target_api,
            constant_buffers: BTreeMap::new(),
            storage_buffers: BTreeMap::new(),
            local_memories: BTreeMap::new(),
            shared_memories: BTreeMap::new(),
            samplers_types: BTreeMap::new(),
            samplers: BTreeMap::new(),
            images: BTreeMap::new(),
            inputs: BTreeMap::new(),
            outputs: BTreeMap::new(),
            inputs_per_patch: BTreeMap::new(),
            outputs_per_patch: BTreeMap::new(),
            indexed_fragment_inputs: Vec::new(),
            indexed_fragment_input_elem_type: InstHandle::NONE,
            indexed_fragment_input_scalar_type: AggregateType::INVALID,
            current_function_index: None,
            shared_spill_base: InstHandle::NONE,
            extra_interface: Vec::new(),
            locals: FxHashMap::default(),
            func_args: FxHashMap::default(),
            functions: FxHashMap::default(),
            labels: FxHashMap::default(),
            loop_targets: FxHashMap::default(),
            current_block: AstNodeId::NONE,
            is_main_function: false,
            may_have_returned: false,
            was_non_uniform_access_declared: false,
            mesh_plane_store: None,
        }
    }

    #[inline]
    pub const fn delegates(&self) -> &'static SpirvDelegates {
        &SpirvDelegates::INSTANCE
    }

    /// Storage class for constant vs storage buffers (`CodeGenContext.BufferStorageClass`).
    ///
    /// Uses `Uniform` (with `BufferBlock`) in SPIR-V 1.3 and `StorageBuffer` (with `Block`) for
    /// storage buffers in SPIR-V 1.4 task/mesh shaders.
    #[inline]
    pub const fn buffer_storage_class(&self, is_buffer: bool) -> StorageClass {
        if is_buffer && self.properties.mesh.is_some() {
            StorageClass::StorageBuffer
        } else {
            StorageClass::Uniform
        }
    }

    /// Lazily declare the Switch 2 mesh plane store function (`CodeGenContext.MeshPlaneStore`).
    pub fn mesh_plane_store(&mut self) -> InstHandle {
        if let Some(f) = self.mesh_plane_store {
            return f;
        }
        let t_void = self.type_void();
        let t_u32 = self.type_u32();
        let t_fn = self.module.type_function(t_void, &[t_u32, t_u32]);
        let f = self
            .module
            .function(t_void, FunctionControlMask::MASK_NONE, t_fn);
        self.mesh_plane_store = Some(f);
        f
    }

    #[inline]
    pub const fn has_mesh_plane_store(&self) -> bool {
        self.mesh_plane_store.is_some()
    }

    pub fn start_function(&mut self, is_main_function: bool) {
        self.is_main_function = is_main_function;
        self.may_have_returned = false;
        self.locals.clear();
        self.func_args.clear();
    }

    pub fn enter_block(&mut self, block: AstNodeId) -> XlateResult<()> {
        self.current_block = block;
        let label = self
            .labels
            .entry(block)
            .or_default()
            .get_next_label_auto_increment(&mut self.module);
        self.module.add_label(label)
    }

    pub fn get_first_label(&mut self, block: AstNodeId) -> InstHandle {
        self.labels
            .entry(block)
            .or_default()
            .get_label(&mut self.module, 0)
    }

    pub fn get_next_label(&mut self, block: AstNodeId) -> InstHandle {
        self.labels
            .entry(block)
            .or_default()
            .get_next_label(&mut self.module)
    }

    pub fn new_block(&mut self) -> XlateResult<InstHandle> {
        let label = self.module.new_label();
        self.module.branch(label);
        self.module.add_label(label)?;
        Ok(label)
    }

    /// Collect all entry point interface variables in deterministic order (`CodeGenContext.GetMainInterface`).
    pub fn get_main_interface(&self) -> Vec<InstHandle> {
        let mut iface = Vec::with_capacity(
            self.inputs.len()
                + self.indexed_fragment_inputs.len()
                + self.outputs.len()
                + self.inputs_per_patch.len()
                + self.outputs_per_patch.len()
                + self.extra_interface.len(),
        );
        iface.extend(self.inputs.values().copied());
        iface.extend(self.indexed_fragment_inputs.iter().copied());
        iface.extend(self.outputs.values().copied());
        iface.extend(self.inputs_per_patch.values().copied());
        iface.extend(self.outputs_per_patch.values().copied());
        iface.extend(self.extra_interface.iter().copied());
        iface
    }

    #[inline]
    pub fn declare_local(&mut self, local: AstNodeId, spv_local: InstHandle) {
        self.locals.insert(local, spv_local);
    }

    #[inline]
    pub fn declare_argument(&mut self, arg_index: i32, spv_arg: InstHandle) {
        self.func_args.insert(arg_index, spv_arg);
    }

    #[inline]
    pub fn declare_function(&mut self, func_index: i32, info_index: usize, spv_func: InstHandle) {
        self.functions.insert(func_index, (info_index, spv_func));
    }

    pub fn get_local_pointer(&self, local: AstNodeId) -> XlateResult<InstHandle> {
        self.locals
            .get(&local)
            .copied()
            .ok_or_else(|| XlateError::Internal(format!("Undeclared AST local {local:?}.")))
    }

    pub fn get_argument_pointer(&self, arg_index: i32) -> XlateResult<InstHandle> {
        self.func_args.get(&arg_index).copied().ok_or_else(|| {
            XlateError::Internal(format!("Undeclared function argument {arg_index}."))
        })
    }

    pub fn get_function(&self, func_index: i32) -> XlateResult<(usize, InstHandle)> {
        self.functions
            .get(&func_index)
            .copied()
            .ok_or_else(|| XlateError::Internal(format!("Undeclared function index {func_index}.")))
    }

    /// Evaluate an AST node to the requested [`AggregateType`] via `crate::inst::generate`
    /// (`CodeGenContext.Get`).
    #[inline]
    pub fn get(&mut self, ty: AggregateType, node: AstNodeId) -> XlateResult<InstHandle> {
        self.get_with_op_gen(ty, node, &mut crate::inst::generate)
    }

    #[inline]
    pub fn get_fp32(&mut self, node: AstNodeId) -> XlateResult<InstHandle> {
        self.get(AggregateType::FP32, node)
    }

    #[inline]
    pub fn get_fp64(&mut self, node: AstNodeId) -> XlateResult<InstHandle> {
        self.get(AggregateType::FP64, node)
    }

    #[inline]
    pub fn get_s32(&mut self, node: AstNodeId) -> XlateResult<InstHandle> {
        self.get(AggregateType::S32, node)
    }

    #[inline]
    pub fn get_u32(&mut self, node: AstNodeId) -> XlateResult<InstHandle> {
        self.get(AggregateType::U32, node)
    }

    /// Evaluate an AST node preserving its native [`AggregateType`] via `crate::inst::generate`
    /// (`CodeGenContext.GetWithType`).
    #[inline]
    pub fn get_with_type(&mut self, node: AstNodeId) -> XlateResult<(InstHandle, AggregateType)> {
        self.get_with_type_op_gen(node, &mut crate::inst::generate)
    }

    /// Evaluate an AST node to the requested [`AggregateType`], dispatching `AstOperation` nodes
    /// through `op_gen` (`CodeGenContext.Get`).
    pub fn get_with_op_gen<F>(
        &mut self,
        ty: AggregateType,
        node: AstNodeId,
        op_gen: &mut F,
    ) -> XlateResult<InstHandle>
    where
        F: FnMut(&mut Self, AstNodeId) -> XlateResult<OperationResult>,
    {
        match self.info.arena.kind(node) {
            Some(AstNodeKind::Operation(_)) => {
                let res = op_gen(self, node)?;
                self.bitcast_if_needed(ty, res.ty, res.value)
            }
            Some(AstNodeKind::Operand(op)) => {
                let op_copy = op.clone();
                match op_copy.ty {
                    OperandType::Argument => self.get_argument(ty, &op_copy),
                    OperandType::Constant => self.get_constant(ty, &op_copy),
                    OperandType::LocalVariable => self.get_local(ty, node, op_copy.var_type),
                    OperandType::Undefined => self.get_undefined(ty),
                    other => Err(XlateError::Internal(format!(
                        "Invalid operand type \"{other:?}\"."
                    ))),
                }
            }
            other => Err(XlateError::Internal(format!(
                "Unsupported AST node kind in CodeGenContext::get: {other:?}"
            ))),
        }
    }

    /// Evaluate an AST node preserving its native [`AggregateType`] (`CodeGenContext.GetWithType`).
    pub fn get_with_type_op_gen<F>(
        &mut self,
        node: AstNodeId,
        op_gen: &mut F,
    ) -> XlateResult<(InstHandle, AggregateType)>
    where
        F: FnMut(&mut Self, AstNodeId) -> XlateResult<OperationResult>,
    {
        match self.info.arena.kind(node) {
            Some(AstNodeKind::Operation(_)) => {
                let res = op_gen(self, node)?;
                Ok((res.value, res.ty))
            }
            Some(AstNodeKind::Operand(op)) => {
                if op.ty == OperandType::LocalVariable {
                    let var_ty = op.var_type;
                    let val = self.get_local(var_ty, node, var_ty)?;
                    Ok((val, var_ty))
                } else {
                    Err(XlateError::Internal(format!(
                        "Invalid operand type \"{:?}\" in get_with_type.",
                        op.ty
                    )))
                }
            }
            other => Err(XlateError::Internal(format!(
                "Unsupported AST node kind in CodeGenContext::get_with_type: {other:?}"
            ))),
        }
    }

    pub fn get_undefined(&mut self, ty: AggregateType) -> XlateResult<InstHandle> {
        match ty {
            AggregateType::BOOL => {
                let t = self.type_bool();
                Ok(self.module.constant_false(t))
            }
            AggregateType::FP32 => {
                let t = self.type_fp32();
                Ok(self.module.constant_f32(t, 0.0_f32))
            }
            AggregateType::FP64 => {
                let t = self.type_fp64();
                Ok(self.module.constant_f64(t, 0.0_f64))
            }
            _ => {
                let t = self.get_type(ty, 1)?;
                Ok(self.module.constant_i32(t, 0))
            }
        }
    }

    pub fn get_constant(
        &mut self,
        ty: AggregateType,
        operand: &AstOperandData,
    ) -> XlateResult<InstHandle> {
        match ty {
            AggregateType::BOOL => {
                let t = self.type_bool();
                if operand.value != 0 {
                    Ok(self.module.constant_true(t))
                } else {
                    Ok(self.module.constant_false(t))
                }
            }
            AggregateType::FP32 => {
                let t = self.type_fp32();
                Ok(self
                    .module
                    .constant_f32(t, f32::from_bits(operand.value as u32)))
            }
            AggregateType::FP64 => {
                let t = self.type_fp64();
                Ok(self
                    .module
                    .constant_f64(t, f64::from(f32::from_bits(operand.value as u32))))
            }
            AggregateType::S32 => {
                let t = self.type_s32();
                Ok(self.module.constant_i32(t, operand.value))
            }
            AggregateType::U32 => {
                let t = self.type_u32();
                Ok(self.module.constant_u32(t, operand.value as u32))
            }
            _ => Err(XlateError::Internal(format!(
                "Invalid constant type \"{ty:?}\"."
            ))),
        }
    }

    pub fn get_local(
        &mut self,
        dst_type: AggregateType,
        local: AstNodeId,
        src_type: AggregateType,
    ) -> XlateResult<InstHandle> {
        let spv_src_ty = self.get_type(src_type, 1)?;
        let ptr = self.get_local_pointer(local)?;
        let loaded = self.module.load(spv_src_ty, ptr, None, &[]);
        self.bitcast_if_needed(dst_type, src_type, loaded)
    }

    pub fn get_argument(
        &mut self,
        dst_type: AggregateType,
        func_arg: &AstOperandData,
    ) -> XlateResult<InstHandle> {
        let src_type = func_arg.var_type;
        let spv_src_ty = self.get_type(src_type, 1)?;
        let ptr = self.get_argument_pointer(func_arg.value)?;
        let loaded = self.module.load(spv_src_ty, ptr, None, &[]);
        self.bitcast_if_needed(dst_type, src_type, loaded)
    }

    /// Resolve an [`AggregateType`] (scalar, vector, fixed/runtime array) into its SPIR-V type handle
    /// (`CodeGenContext.GetType`).
    pub fn get_type(&mut self, ty: AggregateType, length: i32) -> XlateResult<InstHandle> {
        if ty.intersects(AggregateType::ARRAY) {
            let elem = self.get_type(ty.difference(AggregateType::ARRAY), 1)?;
            if length > 0 {
                let t_u32 = self.type_u32();
                let len_const = self.module.constant_i32(t_u32, length);
                Ok(self.module.type_array(elem, len_const, false))
            } else {
                Ok(self.module.type_runtime_array(elem, false))
            }
        } else if ty.intersects(AggregateType::ELEMENT_COUNT_MASK) {
            let vec_len = match ty.intersection(AggregateType::ELEMENT_COUNT_MASK) {
                AggregateType::VECTOR2 => 2,
                AggregateType::VECTOR3 => 3,
                AggregateType::VECTOR4 => 4,
                _ => 1,
            };
            let elem = self.get_type(ty.difference(AggregateType::ELEMENT_COUNT_MASK), 1)?;
            Ok(self.module.type_vector(elem, vec_len))
        } else {
            match ty {
                AggregateType::VOID => Ok(self.type_void()),
                AggregateType::BOOL => Ok(self.type_bool()),
                AggregateType::FP32 => Ok(self.type_fp32()),
                AggregateType::FP64 => Ok(self.type_fp64()),
                AggregateType::S32 => Ok(self.type_s32()),
                AggregateType::U32 => Ok(self.type_u32()),
                _ => Err(XlateError::Internal(format!(
                    "Invalid attribute type \"{ty:?}\"."
                ))),
            }
        }
    }

    /// Bitcast / convert `value` from `src_type` to `dst_type` (`CodeGenContext.BitcastIfNeeded`).
    pub fn bitcast_if_needed(
        &mut self,
        dst_type: AggregateType,
        src_type: AggregateType,
        value: InstHandle,
    ) -> XlateResult<InstHandle> {
        if dst_type == src_type {
            return Ok(value);
        }

        if dst_type == AggregateType::BOOL {
            let as_s32 = self.bitcast_if_needed(AggregateType::S32, src_type, value)?;
            let t_bool = self.type_bool();
            let t_s32 = self.type_s32();
            let zero = self.module.constant_i32(t_s32, 0);
            Ok(self.module.i_not_equal(t_bool, as_s32, zero))
        } else if src_type == AggregateType::BOOL {
            let t_s32 = self.type_s32();
            let int_true = self.module.constant_i32(t_s32, ir_consts::TRUE);
            let int_false = self.module.constant_i32(t_s32, ir_consts::FALSE);
            let sel = self.module.select(t_s32, value, int_true, int_false);
            self.bitcast_if_needed(dst_type, AggregateType::S32, sel)
        } else {
            let dst_spv = self.get_type(dst_type, 1)?;
            Ok(self.module.bitcast(dst_spv, value))
        }
    }

    #[inline]
    pub fn type_void(&mut self) -> InstHandle {
        self.module.type_void()
    }

    #[inline]
    pub fn type_bool(&mut self) -> InstHandle {
        self.module.type_bool()
    }

    #[inline]
    pub fn type_s32(&mut self) -> InstHandle {
        self.module.type_int(32, true)
    }

    #[inline]
    pub fn type_u32(&mut self) -> InstHandle {
        self.module.type_int(32, false)
    }

    #[inline]
    pub fn type_fp32(&mut self) -> InstHandle {
        self.module.type_float(32)
    }

    #[inline]
    pub fn type_fp64(&mut self) -> InstHandle {
        self.module.type_float(64)
    }
}
