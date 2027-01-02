//! SPIR-V constants, opcodes, decorations, capabilities, and prepass bitmasks.
//!
//! Matches `dm/gfx/tools/vk_android_spv.py` and `dm/gfx/tools/dmsh_spv.c`.

/// SPIR-V magic word (`0x07230203`).
pub const MAGIC: u32 = 0x0723_0203;

/// Maximum ID bound supported by dense bitmaps on 8 GB Android devices (`16 MiB` IDs).
pub const SPV_MAX_BOUND: u32 = 16 * 1024 * 1024;

/// Maximum ID bound supported by single-pass fast scratch paths (`2 MiB` IDs).
pub const SPV_MAX_FAST_BOUND: u32 = 2 * 1024 * 1024;

// Conservative prepass bitmask (`SPV_NEED_*`): if a bit is 0, the matching pass is a guaranteed no-op.
pub const SPV_NEED_LOWER_IMG_OFF: u32 = 1 << 0;
pub const SPV_NEED_SIMPLIFY_HELPER: u32 = 1 << 1;
pub const SPV_NEED_SCALE_IDENTITY: u32 = 1 << 2;
pub const SPV_NEED_LOOP_POOL: u32 = 1 << 3;
pub const SPV_NEED_BUFFER_TEX: u32 = 1 << 4;
pub const SPV_NEED_QUERY_IMG_LOAD: u32 = 1 << 5;
pub const SPV_NEED_NONUNIFORM: u32 = 1 << 6;
pub const SPV_NEED_FORMATLESS_CAPS: u32 = 1 << 7;
pub const SPV_NEED_TXQ_EXTRA: u32 = 1 << 8;
pub const SPV_NEED_SAFE_RSQ: u32 = 1 << 9;
pub const SPV_NEED_PROMOTE: u32 = 1 << 10;
pub const SPV_NEED_CACHE_RAW_LOAD: u32 = 1 << 11;
pub const SPV_NEED_HMMA: u32 = 1 << 12;
pub const SPV_NEED_PRIVATE_VP: u32 = 1 << 13;
pub const SPV_NEED_PROMOTED_IN_C: u32 = 1 << 30;

// SPIR-V opcodes
pub const OP_SOURCE: u32 = 3;
pub const OP_SOURCE_EXTENSION: u32 = 4;
pub const OP_NAME: u32 = 5;
pub const OP_MEMBER_NAME: u32 = 6;
pub const OP_STRING: u32 = 7;
pub const OP_EXTENSION: u32 = 10;
pub const OP_EXT_INST_IMPORT: u32 = 11;
pub const OP_EXT_INST: u32 = 12;
pub const OP_MEMORY_MODEL: u32 = 14;
pub const OP_ENTRY_POINT: u32 = 15;
pub const OP_EXECUTION_MODE: u32 = 16;
pub const OP_CAPABILITY: u32 = 17;
pub const OP_TYPE_VOID: u32 = 19;
pub const OP_TYPE_BOOL: u32 = 20;
pub const OP_TYPE_INT: u32 = 21;
pub const OP_TYPE_FLOAT: u32 = 22;
pub const OP_TYPE_VECTOR: u32 = 23;
pub const OP_TYPE_IMAGE: u32 = 25;
pub const OP_TYPE_SAMPLER: u32 = 26;
pub const OP_TYPE_SAMPLED_IMAGE: u32 = 27;
pub const OP_TYPE_ARRAY: u32 = 28;
pub const OP_TYPE_RUNTIME_ARRAY: u32 = 29;
pub const OP_TYPE_STRUCT: u32 = 30;
pub const OP_TYPE_POINTER: u32 = 32;
pub const OP_TYPE_FUNCTION: u32 = 33;
pub const OP_CONSTANT_TRUE: u32 = 41;
pub const OP_CONSTANT_FALSE: u32 = 42;
pub const OP_CONSTANT: u32 = 43;
pub const OP_CONSTANT_COMPOSITE: u32 = 44;
pub const OP_CONSTANT_NULL: u32 = 46;
pub const OP_SPEC_CONSTANT_FALSE: u32 = 49;
pub const OP_SPEC_CONSTANT: u32 = 50;
pub const OP_FUNCTION: u32 = 54;
pub const OP_FUNCTION_PARAMETER: u32 = 55;
pub const OP_FUNCTION_END: u32 = 56;
pub const OP_FUNCTION_CALL: u32 = 57;
pub const OP_VARIABLE: u32 = 59;
pub const OP_IMAGE_TEXEL_POINTER: u32 = 60;
pub const OP_LOAD: u32 = 61;
pub const OP_STORE: u32 = 62;
pub const OP_COPY_MEMORY: u32 = 63;
pub const OP_COPY_MEMORY_SIZED: u32 = 64;
pub const OP_ACCESS_CHAIN: u32 = 65;
pub const OP_IN_BOUNDS_ACCESS_CHAIN: u32 = 66;
pub const OP_PTR_ACCESS_CHAIN: u32 = 67;
pub const OP_DECORATE: u32 = 71;
pub const OP_MEMBER_DECORATE: u32 = 72;
pub const OP_VECTOR_INSERT_DYNAMIC: u32 = 78;
pub const OP_VECTOR_SHUFFLE: u32 = 79;
pub const OP_COMPOSITE_CONSTRUCT: u32 = 80;
pub const OP_COMPOSITE_EXTRACT: u32 = 81;
pub const OP_COMPOSITE_INSERT: u32 = 82;
pub const OP_COPY_OBJECT: u32 = 83;
pub const OP_SAMPLED_IMAGE: u32 = 86;
pub const OP_IMAGE_SAMPLE_IMPL: u32 = 87;
pub const OP_IMAGE_SAMPLE_EXPL: u32 = 88;
pub const OP_IMAGE_SAMPLE_DREF_IMPL: u32 = 89;
pub const OP_IMAGE_SAMPLE_DREF_EXPL: u32 = 90;
pub const OP_IMAGE_FETCH: u32 = 95;
pub const OP_IMAGE_READ: u32 = 98;
pub const OP_IMAGE_WRITE: u32 = 99;
pub const OP_IMAGE: u32 = 100;
pub const OP_IMAGE_QUERY_SIZE_LOD: u32 = 103;
pub const OP_IMAGE_QUERY_SIZE: u32 = 104;
pub const OP_IMAGE_QUERY_LOD: u32 = 105;
pub const OP_IMAGE_QUERY_LEVELS: u32 = 106;
pub const OP_CONVERT_F_TO_S: u32 = 110;
pub const OP_CONVERT_S_TO_F: u32 = 111;
pub const OP_CONVERT_U_TO_PTR: u32 = 120;
pub const OP_BITCAST: u32 = 124;
pub const OP_IADD: u32 = 128;
pub const OP_FADD: u32 = 129;
pub const OP_ISUB: u32 = 130;
pub const OP_IMUL: u32 = 132;
pub const OP_FMUL: u32 = 133;
pub const OP_FDIV: u32 = 136;
pub const OP_LOGICAL_OR: u32 = 166;
pub const OP_LOGICAL_AND: u32 = 167;
pub const OP_LOGICAL_NOT: u32 = 168;
pub const OP_SELECT: u32 = 169;
pub const OP_IEQUAL: u32 = 170;
pub const OP_INOT_EQUAL: u32 = 171;
pub const OP_ULESS_THAN: u32 = 176;
pub const OP_ULESS_THAN_EQUAL: u32 = 178;
pub const OP_FORD_EQUAL: u32 = 180;
pub const OP_FUNORD_NOT_EQUAL: u32 = 183;
pub const OP_FORD_LESS: u32 = 184;
pub const OP_FORD_GREATER: u32 = 186;
pub const OP_FORD_LESS_EQUAL: u32 = 188;
pub const OP_FORD_GREATER_EQUAL: u32 = 190;
pub const OP_SHR_LOGICAL: u32 = 194;
pub const OP_SHR_ARITH: u32 = 195;
pub const OP_SHL_LOGICAL: u32 = 196;
pub const OP_BITWISE_OR: u32 = 197;
pub const OP_BITWISE_XOR: u32 = 198;
pub const OP_BITWISE_AND: u32 = 199;
pub const OP_EMIT_VERTEX: u32 = 218;
pub const OP_END_PRIMITIVE: u32 = 219;
pub const OP_EMIT_STREAM_VERTEX: u32 = 220;
pub const OP_END_STREAM_PRIMITIVE: u32 = 221;
pub const OP_CONTROL_BARRIER: u32 = 224;
pub const OP_MEMORY_BARRIER: u32 = 225;
pub const OP_ATOMIC_STORE: u32 = 228;
pub const OP_ATOMIC_COMPARE_EXCHANGE: u32 = 230;
pub const OP_ATOMIC_OR: u32 = 241;
pub const OP_PHI: u32 = 245;
pub const OP_LOOP_MERGE: u32 = 246;
pub const OP_SELECTION_MERGE: u32 = 247;
pub const OP_LABEL: u32 = 248;
pub const OP_BRANCH: u32 = 249;
pub const OP_BRANCH_CONDITIONAL: u32 = 250;
pub const OP_SWITCH: u32 = 251;
pub const OP_KILL: u32 = 252;
pub const OP_RETURN: u32 = 253;
pub const OP_RETURN_VALUE: u32 = 254;
pub const OP_GROUP_NON_UNIFORM_SHUFFLE: u32 = 345;
pub const OP_EMIT_MESH_TASKS_EXT: u32 = 5294;
pub const OP_SET_MESH_OUTPUTS_EXT: u32 = 5295;
pub const OP_BEGIN_INTERLOCK_EXT: u32 = 5364;
pub const OP_END_INTERLOCK_EXT: u32 = 5365;

// Decorations
pub const DEC_SPEC_ID: u32 = 1;
pub const DEC_BLOCK: u32 = 2;
pub const DEC_BUFFER_BLOCK: u32 = 3;
pub const DEC_ARRAY_STRIDE: u32 = 6;
pub const DEC_BUILTIN: u32 = 11;
pub const DEC_LOCATION: u32 = 30;
pub const DEC_INDEX: u32 = 32;
pub const DEC_BINDING: u32 = 33;
pub const DEC_SET: u32 = 34;
pub const DEC_OFFSET: u32 = 35;
pub const DEC_PER_PRIMITIVE: u32 = 5271;
pub const DEC_NON_UNIFORM: u32 = 5300;

// Storage classes
pub const SC_UNIFORM_CONSTANT: u32 = 0;
pub const SC_INPUT: u32 = 1;
pub const SC_UNIFORM: u32 = 2;
pub const SC_OUTPUT: u32 = 3;
pub const SC_WORKGROUP: u32 = 4;
pub const SC_PRIVATE: u32 = 6;
pub const SC_FUNCTION: u32 = 7;
pub const SC_PUSH_CONSTANT: u32 = 9;
pub const SC_STORAGE_BUFFER: u32 = 12;
pub const SC_PHYSICAL_STORAGE_BUFFER: u32 = 5349;

// Builtins
pub const BUILTIN_POSITION: u32 = 0;
pub const BUILTIN_VIEWPORT_INDEX: u32 = 10;
pub const BUILTIN_SUBGROUP_SIZE: u32 = 36;
pub const BUILTIN_SUBGROUP_ID: u32 = 40;
pub const BUILTIN_SUBGROUP_LOCAL_INVOCATION_ID: u32 = 41;
pub const BUILTIN_VERTEX_INDEX: u32 = 42;
pub const BUILTIN_INSTANCE_INDEX: u32 = 43;
pub const BUILTIN_VIEWPORT_MASK_NV: u32 = 5253;

// VkDescriptorType
pub const VK_SAMPLER: u32 = 0;
pub const VK_COMBINED: u32 = 1;
pub const VK_SAMPLED_IMAGE: u32 = 2;
pub const VK_STORAGE_IMAGE: u32 = 3;
pub const VK_UNIFORM_TEXEL: u32 = 4;
pub const VK_STORAGE_TEXEL: u32 = 5;
pub const VK_UNIFORM_BUFFER: u32 = 6;
pub const VK_STORAGE_BUFFER: u32 = 7;

pub const DIM_BUFFER: u32 = 5;

// Execution modes
pub const EM_SPACING_EQUAL: u32 = 1;
pub const EM_SPACING_FRAC_EVEN: u32 = 2;
pub const EM_SPACING_FRAC_ODD: u32 = 3;
pub const EM_ORDER_CW: u32 = 4;
pub const EM_ORDER_CCW: u32 = 5;
pub const EM_POINT_MODE: u32 = 10;
pub const EXEC_MODE_LOCAL_SIZE: u32 = 17;
pub const EM_TRIANGLES: u32 = 22;
pub const EM_QUADS: u32 = 24;
pub const EM_ISOLINES: u32 = 25;

// Capabilities
pub const CAP_FLOAT64: u32 = 10;
pub const CAP_IMAGE_QUERY: u32 = 50;
pub const CAP_READ_WITHOUT_FORMAT: u32 = 55;
pub const CAP_WRITE_WITHOUT_FORMAT: u32 = 56;
pub const CAP_GROUP_NON_UNIFORM: u32 = 61;
pub const CAP_VIEWPORT_INDEX_LAYER: u32 = 5254;
pub const CAP_VIEWPORT_MASK_NV: u32 = 5255;
pub const CAP_MESH_SHADING: u32 = 5283;
pub const CAP_SHADER_NON_UNIFORM: u32 = 5301;
pub const CAP_SAMPLED_IMAGE_ARRAY_NU: u32 = 5307;
pub const CAP_STORAGE_IMAGE_ARRAY_NU: u32 = 5309;

// GLSL.std.450 instruction numbers
pub const GLSL_ROUND: u32 = 1;
pub const GLSL_FABS: u32 = 4;
pub const GLSL_INVERSE_SQRT: u32 = 32;
pub const GLSL_FMIN: u32 = 37;
pub const GLSL_UMIN: u32 = 38;
pub const GLSL_FMAX: u32 = 40;
pub const GLSL_FCLAMP: u32 = 43;
pub const GLSL_SCLAMP: u32 = 45;
pub const GLSL_FMA: u32 = 50;
pub const GLSL_PACK_HALF_2X16: u32 = 58;
pub const GLSL_UNPACK_HALF_2X16: u32 = 62;
pub const GLSL_NMIN: u32 = 79;
pub const GLSL_NMAX: u32 = 80;
pub const GLSL_NCLAMP: u32 = 81;

// Misc constants matching vk_android_spv.py
pub const SCOPE_SUBGROUP: u32 = 3;
pub const SEM_ACQ_REL_WORKGROUP: u32 = 0x8 | 0x100;
pub const LOOP_DONT_UNROLL: u32 = 0x2;
pub const HMMA_NAME: &str = "dmsh_hmma16816_f16";
pub const HMMA_KEEP: usize = 2;
pub const GMEM_MAP_SINK_WORDS: [u32; 2] = [6, 7];
pub const GMEM_RUN_WORDS: usize = 4;
pub const GMEM_CACHE_MIN_CALLS: usize = 4;
pub const SUPPORT_RENDER_SCALE: u32 = 5;
pub const TF_BINDING_CTL: u32 = 63;
pub const TF_BINDING_BUF: u32 = 59;

/// Map SPIR-V `ExecutionModel` word to Polar's two-letter stage tag.
pub const fn exec_model_name(model: u32) -> Option<&'static str> {
    match model {
        0 => Some("vs"),
        1 => Some("hs"),
        2 => Some("ds"),
        3 => Some("gs"),
        4 => Some("ps"),
        5 => Some("cs"),
        5364 => Some("ts"),
        5365 => Some("ms"),
        _ => None,
    }
}

/// Map SPIR-V `Capability` word to its canonical name (matches `vk_android_spv.py::CAPS`).
pub const fn cap_name(cap: u32) -> Option<&'static str> {
    match cap {
        1 => Some("Shader"),
        2 => Some("Geometry"),
        3 => Some("Tessellation"),
        9 => Some("Float16"),
        10 => Some("Float64"),
        11 => Some("Int64"),
        12 => Some("Int64Atomics"),
        22 => Some("Int16"),
        25 => Some("ImageGatherExtended"),
        27 => Some("StorageImageMultisample"),
        32 => Some("ClipDistance"),
        33 => Some("CullDistance"),
        34 => Some("ImageCubeArray"),
        35 => Some("SampleRateShading"),
        39 => Some("Int8"),
        43 => Some("Sampled1D"),
        44 => Some("Image1D"),
        45 => Some("SampledCubeArray"),
        46 => Some("SampledBuffer"),
        47 => Some("ImageBuffer"),
        48 => Some("ImageMSArray"),
        49 => Some("StorageImageExtendedFormats"),
        50 => Some("ImageQuery"),
        51 => Some("DerivativeControl"),
        52 => Some("InterpolationFunction"),
        53 => Some("TransformFeedback"),
        54 => Some("GeometryStreams"),
        55 => Some("StorageImageReadWithoutFormat"),
        56 => Some("StorageImageWriteWithoutFormat"),
        57 => Some("MultiViewport"),
        61 => Some("GroupNonUniform"),
        62 => Some("GroupNonUniformVote"),
        63 => Some("GroupNonUniformArithmetic"),
        64 => Some("GroupNonUniformBallot"),
        65 => Some("GroupNonUniformShuffle"),
        66 => Some("GroupNonUniformShuffleRelative"),
        67 => Some("GroupNonUniformClustered"),
        68 => Some("GroupNonUniformQuad"),
        4423 => Some("SubgroupBallotKHR"),
        4427 => Some("DrawParameters"),
        4431 => Some("SubgroupVoteKHR"),
        5013 => Some("ImageGatherBiasLodAMD"),
        5251 => Some("GeometryShaderPassthroughNV"),
        5254 => Some("ShaderViewportIndexLayerEXT"),
        5255 => Some("ShaderViewportMaskNV"),
        5283 => Some("MeshShadingEXT"),
        5347 => Some("PhysicalStorageBufferAddresses"),
        5363 => Some("FragmentShaderSampleInterlockEXT"),
        5372 => Some("FragmentShaderShadingRateInterlockEXT"),
        5378 => Some("FragmentShaderPixelInterlockEXT"),
        5379 => Some("DemoteToHelperInvocation"),
        5568 => Some("IntegerFunctions2INTEL"),
        6022 => Some("CooperativeMatrixKHR"),
        6033 => Some("AtomicFloat32AddEXT"),
        _ => None,
    }
}

/// Format a capability word using `cap_name`, falling back to its decimal string.
pub fn cap_name_or_id(cap: u32) -> String {
    match cap_name(cap) {
        Some(s) => s.to_owned(),
        None => cap.to_string(),
    }
}

pub const fn is_no_result_op(op: u32) -> bool {
    matches!(
        op,
        OP_STORE
            | OP_CONTROL_BARRIER
            | OP_MEMORY_BARRIER
            | OP_RETURN
            | OP_RETURN_VALUE
            | OP_LOOP_MERGE
            | OP_SELECTION_MERGE
            | OP_BRANCH
            | OP_BRANCH_CONDITIONAL
            | OP_SWITCH
            | OP_KILL
            | OP_FUNCTION_END
            | OP_COPY_MEMORY
            | OP_COPY_MEMORY_SIZED
            | OP_IMAGE_WRITE
            | OP_EMIT_VERTEX
            | OP_END_PRIMITIVE
            | OP_EMIT_STREAM_VERTEX
            | OP_END_STREAM_PRIMITIVE
            | OP_ATOMIC_STORE
            | OP_EMIT_MESH_TASKS_EXT
            | OP_SET_MESH_OUTPUTS_EXT
    )
}

pub const fn is_subgroup_op(op: u32) -> bool {
    (op >= 333 && op <= 366) || matches!(op, 4421 | 4422 | 4428 | 4429 | 4430 | 4432)
}

pub const fn is_subgroup_builtin(b: u32) -> bool {
    matches!(b, 36 | 37 | 40 | 41 | 4416..=4420)
}

pub const fn is_subgroup_cap(c: u32) -> bool {
    (c >= 61 && c <= 68) || c == 4423 || c == 4431
}

pub const fn is_interlock_cap(c: u32) -> bool {
    matches!(c, 5363 | 5372 | 5378)
}

pub const fn is_interlock_op(op: u32) -> bool {
    matches!(op, OP_BEGIN_INTERLOCK_EXT | OP_END_INTERLOCK_EXT)
}

pub const fn is_interlock_mode(m: u32) -> bool {
    m >= 5366 && m <= 5371
}

pub const fn is_vn_op(op: u32) -> bool {
    matches!(
        op,
        OP_IADD
            | OP_ISUB
            | OP_IMUL
            | OP_SHR_LOGICAL
            | OP_SHR_ARITH
            | OP_SHL_LOGICAL
            | OP_BITWISE_OR
            | OP_BITWISE_XOR
            | OP_BITWISE_AND
    )
}

pub const fn is_run_breaker(op: u32) -> bool {
    matches!(
        op,
        OP_COPY_MEMORY
            | OP_COPY_MEMORY_SIZED
            | OP_IMAGE_WRITE
            | OP_EMIT_VERTEX
            | OP_END_PRIMITIVE
            | OP_EMIT_STREAM_VERTEX
            | OP_END_STREAM_PRIMITIVE
            | OP_CONTROL_BARRIER
            | OP_MEMORY_BARRIER
            | OP_KILL
            | 227
            ..=242
                | 4416
                | 4448
                | OP_EMIT_MESH_TASKS_EXT
                | OP_SET_MESH_OUTPUTS_EXT
                | OP_BEGIN_INTERLOCK_EXT
                | OP_END_INTERLOCK_EXT
                | 5380
    )
}

pub const fn glsl_precise_op(ext_op: u32) -> Option<u32> {
    match ext_op {
        GLSL_FMIN => Some(GLSL_NMIN),
        GLSL_FMAX => Some(GLSL_NMAX),
        GLSL_FCLAMP => Some(GLSL_NCLAMP),
        _ => None,
    }
}

pub const IMAGE_OPERAND_WORDS: [(u32, usize); 8] = [
    (0x01, 1),
    (0x02, 1),
    (0x04, 2),
    (0x08, 1),
    (0x10, 1),
    (0x20, 1),
    (0x40, 1),
    (0x80, 1),
];

pub const ALPHA_CMP: [(u32, u32); 6] = [
    (2, OP_FORD_LESS),
    (3, OP_FORD_EQUAL),
    (4, OP_FORD_LESS_EQUAL),
    (5, OP_FORD_GREATER),
    (6, OP_FUNORD_NOT_EQUAL),
    (7, OP_FORD_GREATER_EQUAL),
];
