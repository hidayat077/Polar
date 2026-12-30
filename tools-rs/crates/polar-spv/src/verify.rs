//! Fast 2-pass structural SPIR-V verifier for Vulkan 1.3 modules.
//!
//! Designed for on-device Android `DMSH_VK_VALIDATE=fast` builds where `polar-xlate` + `polar-spv`
//! output is already validated in CI and Layer C tests. Rejects binary, header, framing, section
//! ordering, CFG/block-termination, SSA ID bound/duplicate/dangling-reference, and
//! `ImageOperandsMask` corruption while guaranteeing zero false positives on valid Vulkan 1.3
//! SPIR-V modules.

use crate::consts::{
    MAGIC, OP_ACCESS_CHAIN, OP_BITCAST, OP_BRANCH, OP_BRANCH_CONDITIONAL, OP_CAPABILITY,
    OP_COMPOSITE_CONSTRUCT, OP_COMPOSITE_EXTRACT, OP_COMPOSITE_INSERT, OP_COPY_OBJECT, OP_DECORATE,
    OP_EMIT_MESH_TASKS_EXT, OP_ENTRY_POINT, OP_EXECUTION_MODE, OP_EXTENSION, OP_EXT_INST,
    OP_EXT_INST_IMPORT, OP_FUNCTION, OP_FUNCTION_CALL, OP_FUNCTION_END, OP_FUNCTION_PARAMETER,
    OP_IMAGE_WRITE, OP_IN_BOUNDS_ACCESS_CHAIN, OP_KILL, OP_LABEL, OP_LOAD, OP_LOOP_MERGE,
    OP_MEMBER_DECORATE, OP_MEMORY_MODEL, OP_PHI, OP_PTR_ACCESS_CHAIN, OP_RETURN, OP_RETURN_VALUE,
    OP_SELECTION_MERGE, OP_STORE, OP_SWITCH, OP_TYPE_INT, OP_VARIABLE, OP_VECTOR_SHUFFLE,
    SC_FUNCTION, SPV_MAX_BOUND,
};
use crate::passes::image_operands_mask_at;

const KIND_UNDEF: u8 = 0;
const KIND_VAL: u8 = 1;
const KIND_TYPE: u8 = 2;
const KIND_LABEL: u8 = 3;
const KIND_FUNC: u8 = 4;

// Additional SPIR-V opcodes not exported from `consts`.
const OP_NOP: u32 = 0;
const OP_LINE: u32 = 8;
const OP_TYPE_FORWARD_POINTER: u32 = 39;
const OP_DECORATION_GROUP: u32 = 73;
const OP_UNREACHABLE: u32 = 255;
const OP_NO_LINE: u32 = 317;
const OP_EXECUTION_MODE_ID: u32 = 331;
const OP_DECORATE_ID: u32 = 332;
const OP_TERMINATE_INVOCATION: u32 = 4416;
const OP_IGNORE_INTERSECTION_KHR: u32 = 4448;
const OP_TERMINATE_RAY_KHR: u32 = 4449;
const OP_IGNORE_INTERSECTION_NV: u32 = 5335;
const OP_TERMINATE_RAY_NV: u32 = 5336;
const OP_DECORATE_STRING: u32 = 5632;
const OP_MEMBER_DECORATE_STRING: u32 = 5633;

/// Official SPIR-V 1.6 `ImageOperandsMask` legal bits (bit `0x8000` is unused).
const KNOWN_IMG_MASK: u32 = 0x1_7FFF;

/// Cap retained scratch capacity after unusually large modules to keep per-thread RSS bounded on
/// 8 GB Android devices (`262_144` IDs ≈ 1.5 MiB across the three ID tables).
const SCRATCH_SHRINK_THRESHOLD: usize = 262_144;
const SCRATCH_KEEP_CAP: usize = 65_536;

/// Reusable scratch buffers for [`verify_fast_with_scratch`].
///
/// Reusing one instance per worker thread avoids per-shader heap allocations.
#[derive(Default)]
pub struct VerifyScratch {
    words: Vec<u32>,
    defined: Vec<u8>,   // 0=undef, 1=val/var, 2=type, 3=label, 4=func
    id_type: Vec<u32>,  // result_id -> result_type (for OpSwitch selector width)
    int_words: Vec<u8>, // OpTypeInt type_id -> literal word count (1 or 2)
}

impl VerifyScratch {
    fn maybe_shrink(&mut self) {
        if self.defined.capacity() > SCRATCH_SHRINK_THRESHOLD {
            self.defined.clear();
            self.defined.shrink_to(SCRATCH_KEEP_CAP);
            self.id_type.clear();
            self.id_type.shrink_to(SCRATCH_KEEP_CAP);
            self.int_words.clear();
            self.int_words.shrink_to(SCRATCH_KEEP_CAP);
        }
        if self.words.capacity() > SCRATCH_SHRINK_THRESHOLD * 4 {
            self.words.clear();
            self.words.shrink_to(SCRATCH_KEEP_CAP * 4);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResultLayout {
    None,
    ResultOnly(u8),
    TypeAndResult(u8),
}

const LAYOUT_NONE: u8 = 0;
const LAYOUT_RES_VAL: u8 = 1;
const LAYOUT_RES_TYPE: u8 = 2;
const LAYOUT_RES_LABEL: u8 = 3;
const LAYOUT_TY_RES_VAL: u8 = 4;
const LAYOUT_TY_RES_FUNC: u8 = 5;

const fn result_layout_code(op: u32) -> u8 {
    match op {
        // No result ID (core SPIR-V 1.0..1.6 + Vulkan KHR/EXT/NV extensions).
        OP_NOP
        | 2 // OpSourceContinued
        | 3 // OpSource
        | 4 // OpSourceExtension
        | 5 // OpName
        | 6 // OpMemberName
        | OP_LINE
        | OP_EXTENSION
        | OP_MEMORY_MODEL
        | OP_ENTRY_POINT
        | OP_EXECUTION_MODE
        | OP_CAPABILITY
        | OP_TYPE_FORWARD_POINTER
        | OP_FUNCTION_END
        | OP_STORE
        | 63 // OpCopyMemory
        | 64 // OpCopyMemorySized
        | OP_DECORATE
        | OP_MEMBER_DECORATE
        | 74 // OpGroupDecorate
        | 75 // OpGroupMemberDecorate
        | OP_IMAGE_WRITE
        | 218 // OpEmitVertex
        | 219 // OpEndPrimitive
        | 220 // OpEmitStreamVertex
        | 221 // OpEndStreamPrimitive
        | 224 // OpControlBarrier
        | 225 // OpMemoryBarrier
        | 228 // OpAtomicStore
        | OP_LOOP_MERGE
        | OP_SELECTION_MERGE
        | OP_BRANCH
        | OP_BRANCH_CONDITIONAL
        | OP_SWITCH
        | OP_KILL
        | OP_RETURN
        | OP_RETURN_VALUE
        | OP_UNREACHABLE
        | 256 // OpLifetimeStart
        | 257 // OpLifetimeStop
        | 260 // OpGroupWaitEvents
        | 297 // OpCommitReadPipe
        | 298 // OpCommitWritePipe
        | 304 // OpGroupCommitReadPipe
        | 305 // OpGroupCommitWritePipe
        | OP_NO_LINE
        | 328 // OpModuleProcessed
        | OP_EXECUTION_MODE_ID
        | OP_DECORATE_ID
        | OP_TERMINATE_INVOCATION
        | 4445 // OpTraceRayKHR
        | 4446 // OpExecuteCallableKHR
        | OP_IGNORE_INTERSECTION_KHR
        | OP_TERMINATE_RAY_KHR
        | 4458 // OpCooperativeMatrixStoreKHR
        | 4473 // OpRayQueryInitializeKHR
        | 4474 // OpRayQueryTerminateKHR
        | 4475 // OpRayQueryGenerateIntersectionKHR
        | 4476 // OpRayQueryConfirmIntersectionKHR
        | OP_EMIT_MESH_TASKS_EXT
        | 5295 // OpSetMeshOutputsEXT
        | OP_IGNORE_INTERSECTION_NV
        | OP_TERMINATE_RAY_NV
        | 5337 // OpTraceNV
        | 5344 // OpExecuteCallableNV
        | 5360 // OpCooperativeMatrixStoreNV
        | 5364 // OpBeginInvocationInterlockEXT
        | 5365 // OpEndInvocationInterlockEXT
        | 5380 // OpDemoteToHelperInvocation
        | OP_DECORATE_STRING
        | OP_MEMBER_DECORATE_STRING => LAYOUT_NONE,

        // Result ID only at inst[1] (no result type).
        7 // OpString
        | OP_EXT_INST_IMPORT
        | OP_DECORATION_GROUP => LAYOUT_RES_VAL,
        19..=38 // OpTypeVoid .. OpTypePipe (39 is OpTypeForwardPointer -> None above)
        | 322 // OpTypePipeStorage
        | 327 // OpTypeNamedBarrier
        | 4456 // OpTypeCooperativeMatrixKHR
        | 4472 // OpTypeRayQueryKHR
        | 5341 // OpTypeAccelerationStructureKHR
        | 5358 // OpTypeCooperativeMatrixNV
        => LAYOUT_RES_TYPE,
        OP_LABEL => LAYOUT_RES_LABEL,

        // Result type at inst[1], result ID at inst[2].
        OP_FUNCTION => LAYOUT_TY_RES_FUNC,
        _ => LAYOUT_TY_RES_VAL,
    }
}

const LAYOUT_LOW: [u8; 256] = {
    let mut table = [0u8; 256];
    let mut i = 0usize;
    while i < 256 {
        table[i] = result_layout_code(i as u32);
        i += 1;
    }
    table
};

#[inline]
const fn result_layout(op: u32) -> ResultLayout {
    let code = if op < 256 {
        LAYOUT_LOW[op as usize]
    } else {
        result_layout_code(op)
    };
    match code {
        LAYOUT_NONE => ResultLayout::None,
        LAYOUT_RES_VAL => ResultLayout::ResultOnly(KIND_VAL),
        LAYOUT_RES_TYPE => ResultLayout::ResultOnly(KIND_TYPE),
        LAYOUT_RES_LABEL => ResultLayout::ResultOnly(KIND_LABEL),
        LAYOUT_TY_RES_FUNC => ResultLayout::TypeAndResult(KIND_FUNC),
        _ => ResultLayout::TypeAndResult(KIND_VAL),
    }
}

#[inline]
const fn is_terminator(op: u32) -> bool {
    matches!(
        op,
        OP_BRANCH
            | OP_BRANCH_CONDITIONAL
            | OP_SWITCH
            | OP_KILL
            | OP_RETURN
            | OP_RETURN_VALUE
            | OP_UNREACHABLE
            | OP_TERMINATE_INVOCATION
            | OP_IGNORE_INTERSECTION_KHR
            | OP_TERMINATE_RAY_KHR
            | OP_EMIT_MESH_TASKS_EXT
            | OP_IGNORE_INTERSECTION_NV
            | OP_TERMINATE_RAY_NV
    )
}

const fn is_pre_function_only_slow(op: u32) -> bool {
    matches!(
        op,
        OP_CAPABILITY
            | OP_EXTENSION
            | OP_EXT_INST_IMPORT
            | OP_MEMORY_MODEL
            | OP_ENTRY_POINT
            | OP_EXECUTION_MODE
            | OP_EXECUTION_MODE_ID
            | OP_DECORATE
            | OP_MEMBER_DECORATE
            | OP_DECORATION_GROUP
            | 74 // OpGroupDecorate
            | 75 // OpGroupMemberDecorate
            | OP_DECORATE_ID
            | OP_DECORATE_STRING
            | OP_MEMBER_DECORATE_STRING
            | 19..=39 // OpType* + OpTypeForwardPointer
            | 322
            | 327
            | 4456
            | 4472
            | 5341
            | 5358
            | 41..=52 // OpConstant* + OpSpecConstant*
    )
}

const PRE_FN_LOW: [bool; 256] = {
    let mut table = [false; 256];
    let mut i = 0usize;
    while i < 256 {
        table[i] = is_pre_function_only_slow(i as u32);
        i += 1;
    }
    table
};

#[inline]
const fn is_pre_function_only(op: u32) -> bool {
    if op < 256 {
        PRE_FN_LOW[op as usize]
    } else {
        is_pre_function_only_slow(op)
    }
}

#[inline]
const fn image_operand_words(mask: u32) -> usize {
    let mut n = 0usize;
    if (mask & 0x0001) != 0 {
        n += 1; // Bias
    }
    if (mask & 0x0002) != 0 {
        n += 1; // Lod
    }
    if (mask & 0x0004) != 0 {
        n += 2; // Grad (dx, dy)
    }
    if (mask & 0x0008) != 0 {
        n += 1; // ConstOffset
    }
    if (mask & 0x0010) != 0 {
        n += 1; // Offset
    }
    if (mask & 0x0020) != 0 {
        n += 1; // ConstOffsets
    }
    if (mask & 0x0040) != 0 {
        n += 1; // Sample
    }
    if (mask & 0x0080) != 0 {
        n += 1; // MinLod
    }
    if (mask & 0x0100) != 0 {
        n += 1; // MakeTexelAvailable (Scope)
    }
    if (mask & 0x0200) != 0 {
        n += 1; // MakeTexelVisible (Scope)
    }
    // 0x0400 NonPrivateTexel, 0x0800 VolatileTexel, 0x1000 SignExtend,
    // 0x2000 ZeroExtend, 0x4000 Nontemporal take 0 extra operand words.
    if (mask & 0x1_0000) != 0 {
        n += 1; // Offsets
    }
    n
}

#[inline]
fn word_has_nul(w: u32) -> bool {
    (w & 0x0000_00ff) == 0
        || (w & 0x0000_ff00) == 0
        || (w & 0x00ff_0000) == 0
        || (w & 0xff00_0000) == 0
}

#[inline]
fn check_any(id: u32, defined: &[u8], bound: u32, op: u32, off: usize) -> Option<String> {
    if id == 0 || id >= bound {
        return Some(format!(
            "word {off}: opcode {op} references out-of-bounds ID %{id} (bound {bound})"
        ));
    }
    if defined[id as usize] == KIND_UNDEF {
        return Some(format!(
            "word {off}: opcode {op} references undefined ID %{id}"
        ));
    }
    None
}

#[inline]
fn check_kind(
    id: u32,
    want: u8,
    want_name: &str,
    defined: &[u8],
    bound: u32,
    op: u32,
    off: usize,
) -> Option<String> {
    if id == 0 || id >= bound {
        return Some(format!(
            "word {off}: opcode {op} references out-of-bounds {want_name} ID %{id} (bound {bound})"
        ));
    }
    let got = defined[id as usize];
    if got != want {
        return Some(format!(
            "word {off}: opcode {op} expected {want_name} ID for %{id} (got kind {got})"
        ));
    }
    None
}

/// Fast 2-pass structural SPIR-V verifier for Vulkan 1.3 modules emitted by `polar-xlate` +
/// `polar-spv`.
///
/// Returns `None` when valid, or `Some(first_error_line)` on structural corruption.
pub fn verify_fast(data: &[u8]) -> Option<String> {
    let mut scratch = VerifyScratch::default();
    verify_fast_with_scratch(data, &mut scratch)
}

/// Reusable-scratch variant of [`verify_fast`].
pub fn verify_fast_with_scratch(data: &[u8], scratch: &mut VerifyScratch) -> Option<String> {
    let res = verify_fast_inner(data, scratch);
    scratch.maybe_shrink();
    res
}

fn verify_fast_inner(data: &[u8], scratch: &mut VerifyScratch) -> Option<String> {
    if data.len() < 20 {
        return Some(format!(
            "SPIR-V module too short: {} bytes (minimum 20)",
            data.len()
        ));
    }
    if !data.len().is_multiple_of(4) {
        return Some(format!(
            "SPIR-V module size {} is not a multiple of 4",
            data.len()
        ));
    }

    let nw = data.len() / 4;
    scratch.words.clear();
    scratch.words.extend(
        data.as_chunks::<4>()
            .0
            .iter()
            .map(|&c| u32::from_le_bytes(c)),
    );

    let words = &scratch.words;
    let magic = words[0];
    if magic != MAGIC {
        return Some(format!(
            "invalid SPIR-V magic 0x{magic:08x} (expected 0x{MAGIC:08x})"
        ));
    }
    let version = words[1];
    let major = (version >> 16) & 0xff;
    let minor = (version >> 8) & 0xff;
    if (version & 0xff00_00ff) != 0 || major != 1 || minor > 6 {
        return Some(format!("invalid SPIR-V version 0x{version:08x}"));
    }
    let bound = words[3];
    if bound == 0 {
        return Some("SPIR-V header has zero ID bound".to_owned());
    }
    if bound > SPV_MAX_BOUND {
        return Some(format!(
            "SPIR-V ID bound {bound} exceeds maximum {SPV_MAX_BOUND}"
        ));
    }
    let schema = words[4];
    if schema != 0 {
        return Some(format!("SPIR-V header has non-zero schema {schema}"));
    }

    let bound_usize = bound as usize;
    scratch.defined.clear();
    scratch.defined.resize(bound_usize, KIND_UNDEF);
    // `id_type` and `int_words` are always written on definition before any Pass 2 read
    // (guarded by `defined[id]`), so we only need length >= `bound`, not a full zero-fill.
    if scratch.id_type.len() < bound_usize {
        scratch.id_type.resize(bound_usize, 0);
    }
    if scratch.int_words.len() < bound_usize {
        scratch.int_words.resize(bound_usize, 0);
    }

    let defined = &mut scratch.defined[..bound_usize];
    let id_type = &mut scratch.id_type[..bound_usize];
    let int_words = &mut scratch.int_words[..bound_usize];

    // Pass 1: instruction framing, section layout, function/block structure, ImageOperandsMask,
    // and SSA ID definitions.
    let mut mem_model_count: u32 = 0;
    let mut entry_point_count: u32 = 0;
    let mut seen_function = false;
    let mut in_function = false;
    let mut func_had_block = false;
    let mut in_block = false;
    let mut in_first_block_vars = false;
    let mut block_terminated = false;

    let mut off = 5usize;
    while off < nw {
        let w0 = words[off];
        let wc = (w0 >> 16) as usize;
        let op = w0 & 0xffff;
        if wc == 0 {
            return Some(format!("word {off}: instruction {op} has zero word count"));
        }
        if off + wc > nw {
            return Some(format!(
                "word {off}: instruction {op} (word count {wc}) extends past end of module ({nw} words)"
            ));
        }
        let inst = &words[off..off + wc];

        // OpLine / OpNoLine are debug annotations that do not affect block state.
        if op == OP_LINE {
            if wc != 4 {
                return Some(format!("word {off}: OpLine must have 4 words (got {wc})"));
            }
            off += wc;
            continue;
        }
        if op == OP_NO_LINE {
            if wc != 1 {
                return Some(format!("word {off}: OpNoLine must have 1 word (got {wc})"));
            }
            off += wc;
            continue;
        }

        // Section ordering: declarations and module-header ops cannot appear inside or after OpFunction.
        if seen_function && is_pre_function_only(op) {
            return Some(format!(
                "word {off}: declaration/header opcode {op} is not allowed inside or after OpFunction"
            ));
        }

        match op {
            OP_MEMORY_MODEL => {
                if wc != 3 {
                    return Some(format!(
                        "word {off}: OpMemoryModel must have 3 words (got {wc})"
                    ));
                }
                mem_model_count += 1;
            }
            OP_ENTRY_POINT => {
                if wc < 4 {
                    return Some(format!(
                        "word {off}: OpEntryPoint must have at least 4 words (got {wc})"
                    ));
                }
                entry_point_count += 1;
            }
            OP_FUNCTION => {
                if wc != 5 {
                    return Some(format!(
                        "word {off}: OpFunction must have 5 words (got {wc})"
                    ));
                }
                if in_function {
                    return Some(format!("word {off}: nested OpFunction"));
                }
                seen_function = true;
                in_function = true;
                func_had_block = false;
                in_block = false;
                in_first_block_vars = false;
                block_terminated = false;
            }
            OP_FUNCTION_PARAMETER => {
                if wc != 3 {
                    return Some(format!(
                        "word {off}: OpFunctionParameter must have 3 words (got {wc})"
                    ));
                }
                if !in_function || func_had_block {
                    return Some(format!(
                        "word {off}: OpFunctionParameter must appear inside OpFunction before first OpLabel"
                    ));
                }
            }
            OP_LABEL => {
                if wc != 2 {
                    return Some(format!("word {off}: OpLabel must have 2 words (got {wc})"));
                }
                if !in_function {
                    return Some(format!("word {off}: OpLabel outside OpFunction"));
                }
                if in_block && !block_terminated {
                    return Some(format!(
                        "word {off}: basic block missing terminator before OpLabel"
                    ));
                }
                let is_first = !func_had_block;
                func_had_block = true;
                in_block = true;
                in_first_block_vars = is_first;
                block_terminated = false;
            }
            OP_FUNCTION_END => {
                if wc != 1 {
                    return Some(format!(
                        "word {off}: OpFunctionEnd must have 1 word (got {wc})"
                    ));
                }
                if !in_function {
                    return Some(format!(
                        "word {off}: OpFunctionEnd without matching OpFunction"
                    ));
                }
                if in_block && !block_terminated {
                    return Some(format!(
                        "word {off}: basic block missing terminator before OpFunctionEnd"
                    ));
                }
                in_function = false;
                func_had_block = false;
                in_block = false;
                in_first_block_vars = false;
                block_terminated = false;
            }
            OP_VARIABLE => {
                if wc != 4 && wc != 5 {
                    return Some(format!(
                        "word {off}: OpVariable must have 4 or 5 words (got {wc})"
                    ));
                }
                let sc = inst[3];
                if in_function {
                    if !in_block {
                        return Some(format!(
                            "word {off}: OpVariable inside OpFunction before first OpLabel"
                        ));
                    }
                    if block_terminated {
                        return Some(format!("word {off}: OpVariable after block terminator"));
                    }
                    if sc != SC_FUNCTION {
                        return Some(format!(
                            "word {off}: non-Function OpVariable (storage class {sc}) inside OpFunction"
                        ));
                    }
                    if !in_first_block_vars {
                        return Some(format!(
                            "word {off}: Function OpVariable must appear at the start of the first block"
                        ));
                    }
                } else {
                    if seen_function {
                        return Some(format!(
                            "word {off}: OpVariable (storage class {sc}) after OpFunction"
                        ));
                    }
                    if sc == SC_FUNCTION {
                        return Some(format!(
                            "word {off}: Function OpVariable outside OpFunction"
                        ));
                    }
                }
            }
            OP_TYPE_FORWARD_POINTER => {
                if wc != 3 {
                    return Some(format!(
                        "word {off}: OpTypeForwardPointer must have 3 words (got {wc})"
                    ));
                }
            }
            _ => {
                if in_function {
                    if !in_block {
                        return Some(format!(
                            "word {off}: opcode {op} inside OpFunction before first OpLabel"
                        ));
                    }
                    if block_terminated {
                        return Some(format!(
                            "word {off}: opcode {op} after block terminator before OpLabel/OpFunctionEnd"
                        ));
                    }
                    in_first_block_vars = false;
                    if is_terminator(op) {
                        block_terminated = true;
                    }
                } else if seen_function && op != OP_NOP {
                    return Some(format!(
                        "word {off}: opcode {op} outside OpFunction after first OpFunction"
                    ));
                }
            }
        }

        // Validate ImageOperandsMask bitfield and exact operand word count.
        if (87..=99).contains(&op) {
            if let Some(mask_idx) = image_operands_mask_at(op) {
                if wc < mask_idx {
                    return Some(format!(
                        "word {off}: image opcode {op} too short ({wc} words, need at least {mask_idx})"
                    ));
                }
                if matches!(op, 88 | 90 | 92 | 94) && wc <= mask_idx {
                    return Some(format!(
                        "word {off}: explicit-LOD image opcode {op} missing ImageOperandsMask"
                    ));
                }
                if wc > mask_idx {
                    let mask = inst[mask_idx];
                    if (mask & !KNOWN_IMG_MASK) != 0 {
                        return Some(format!(
                            "word {off}: image opcode {op} has illegal ImageOperandsMask 0x{mask:08x}"
                        ));
                    }
                    let expected = mask_idx + 1 + image_operand_words(mask);
                    if wc != expected {
                        return Some(format!(
                            "word {off}: image opcode {op} ImageOperandsMask 0x{mask:x} expects {expected} words (got {wc})"
                        ));
                    }
                }
            }
        }

        // Record SSA ID definitions and integer widths.
        match result_layout(op) {
            ResultLayout::None => {}
            ResultLayout::ResultOnly(kind) => {
                if wc < 2 {
                    return Some(format!(
                        "word {off}: opcode {op} missing result ID (word count {wc})"
                    ));
                }
                let id = inst[1];
                if id == 0 || id >= bound {
                    return Some(format!(
                        "word {off}: opcode {op} defines out-of-bounds ID %{id} (bound {bound})"
                    ));
                }
                if defined[id as usize] != KIND_UNDEF {
                    return Some(format!(
                        "word {off}: duplicate definition of ID %{id} at opcode {op}"
                    ));
                }
                defined[id as usize] = kind;
                id_type[id as usize] = 0;
                if kind == KIND_TYPE {
                    int_words[id as usize] = if op == OP_TYPE_INT {
                        if wc != 4 {
                            return Some(format!(
                                "word {off}: OpTypeInt must have 4 words (got {wc})"
                            ));
                        }
                        let width = inst[2];
                        if width == 64 {
                            2
                        } else if width > 0 && width <= 32 {
                            1
                        } else {
                            0
                        }
                    } else {
                        0
                    };
                }
            }
            ResultLayout::TypeAndResult(kind) => {
                if wc < 3 {
                    return Some(format!(
                        "word {off}: opcode {op} missing result type/ID (word count {wc})"
                    ));
                }
                let ty = inst[1];
                let id = inst[2];
                if ty == 0 || ty >= bound {
                    return Some(format!(
                        "word {off}: opcode {op} has out-of-bounds result type %{ty} (bound {bound})"
                    ));
                }
                if id == 0 || id >= bound {
                    return Some(format!(
                        "word {off}: opcode {op} defines out-of-bounds ID %{id} (bound {bound})"
                    ));
                }
                if defined[id as usize] != KIND_UNDEF {
                    return Some(format!(
                        "word {off}: duplicate definition of ID %{id} at opcode {op}"
                    ));
                }
                defined[id as usize] = kind;
                id_type[id as usize] = ty;
            }
        }

        off += wc;
    }

    if in_function {
        return Some("unclosed OpFunction (missing OpFunctionEnd)".to_owned());
    }
    if mem_model_count != 1 {
        return Some(format!(
            "expected exactly 1 OpMemoryModel (found {mem_model_count})"
        ));
    }
    if entry_point_count == 0 {
        return Some("module has no OpEntryPoint".to_owned());
    }

    // Pass 2: validate result types and key SSA ID references.
    off = 5;
    while off < nw {
        let w0 = words[off];
        let wc = (w0 >> 16) as usize;
        let op = w0 & 0xffff;
        let inst = &words[off..off + wc];

        if let ResultLayout::TypeAndResult(_) = result_layout(op) {
            if let Some(err) = check_kind(inst[1], KIND_TYPE, "type", defined, bound, op, off) {
                return Some(err);
            }
        }

        match op {
            OP_ENTRY_POINT => {
                if let Some(err) =
                    check_kind(inst[2], KIND_FUNC, "function", defined, bound, op, off)
                {
                    return Some(err);
                }
                let mut str_end = 3usize;
                let mut found_nul = false;
                while str_end < wc {
                    let w = inst[str_end];
                    str_end += 1;
                    if word_has_nul(w) {
                        found_nul = true;
                        break;
                    }
                }
                if !found_nul {
                    return Some(format!(
                        "word {off}: OpEntryPoint name string is not NUL-terminated"
                    ));
                }
                for &iface_id in &inst[str_end..] {
                    if let Some(err) = check_any(iface_id, defined, bound, op, off) {
                        return Some(err);
                    }
                }
            }
            OP_FUNCTION => {
                if let Some(err) = check_kind(inst[4], KIND_TYPE, "type", defined, bound, op, off) {
                    return Some(err);
                }
            }
            OP_VARIABLE => {
                if wc == 5 {
                    if let Some(err) = check_any(inst[4], defined, bound, op, off) {
                        return Some(err);
                    }
                }
            }
            OP_BRANCH => {
                if wc != 2 {
                    return Some(format!("word {off}: OpBranch must have 2 words (got {wc})"));
                }
                if let Some(err) = check_kind(inst[1], KIND_LABEL, "label", defined, bound, op, off)
                {
                    return Some(err);
                }
            }
            OP_BRANCH_CONDITIONAL => {
                if wc < 4 {
                    return Some(format!(
                        "word {off}: OpBranchConditional must have at least 4 words (got {wc})"
                    ));
                }
                if let Some(err) = check_any(inst[1], defined, bound, op, off) {
                    return Some(err);
                }
                if let Some(err) = check_kind(inst[2], KIND_LABEL, "label", defined, bound, op, off)
                {
                    return Some(err);
                }
                if let Some(err) = check_kind(inst[3], KIND_LABEL, "label", defined, bound, op, off)
                {
                    return Some(err);
                }
            }
            OP_SWITCH => {
                if wc < 3 {
                    return Some(format!(
                        "word {off}: OpSwitch must have at least 3 words (got {wc})"
                    ));
                }
                if let Some(err) = check_any(inst[1], defined, bound, op, off) {
                    return Some(err);
                }
                if let Some(err) = check_kind(inst[2], KIND_LABEL, "label", defined, bound, op, off)
                {
                    return Some(err);
                }
                let sel_ty = id_type[inst[1] as usize] as usize;
                let lit_words =
                    if sel_ty != 0 && sel_ty < bound_usize && defined[sel_ty] == KIND_TYPE {
                        int_words[sel_ty] as usize
                    } else {
                        0
                    };
                if lit_words == 1 || lit_words == 2 {
                    let step = lit_words + 1;
                    if !(wc - 3).is_multiple_of(step) {
                        return Some(format!(
                            "word {off}: OpSwitch case table length {} is not a multiple of {step}",
                            wc - 3
                        ));
                    }
                    let mut idx = 3 + lit_words;
                    while idx < wc {
                        if let Some(err) =
                            check_kind(inst[idx], KIND_LABEL, "label", defined, bound, op, off)
                        {
                            return Some(err);
                        }
                        idx += step;
                    }
                }
            }
            OP_LOOP_MERGE => {
                if wc < 4 {
                    return Some(format!(
                        "word {off}: OpLoopMerge must have at least 4 words (got {wc})"
                    ));
                }
                if let Some(err) = check_kind(inst[1], KIND_LABEL, "label", defined, bound, op, off)
                {
                    return Some(err);
                }
                if let Some(err) = check_kind(inst[2], KIND_LABEL, "label", defined, bound, op, off)
                {
                    return Some(err);
                }
            }
            OP_SELECTION_MERGE => {
                if wc != 3 {
                    return Some(format!(
                        "word {off}: OpSelectionMerge must have 3 words (got {wc})"
                    ));
                }
                if let Some(err) = check_kind(inst[1], KIND_LABEL, "label", defined, bound, op, off)
                {
                    return Some(err);
                }
            }
            OP_RETURN => {
                if wc != 1 {
                    return Some(format!("word {off}: OpReturn must have 1 word (got {wc})"));
                }
            }
            OP_RETURN_VALUE => {
                if wc != 2 {
                    return Some(format!(
                        "word {off}: OpReturnValue must have 2 words (got {wc})"
                    ));
                }
                if let Some(err) = check_any(inst[1], defined, bound, op, off) {
                    return Some(err);
                }
            }
            OP_LOAD => {
                if wc < 4 {
                    return Some(format!(
                        "word {off}: OpLoad must have at least 4 words (got {wc})"
                    ));
                }
                if let Some(err) = check_any(inst[3], defined, bound, op, off) {
                    return Some(err);
                }
            }
            OP_STORE => {
                if wc < 3 {
                    return Some(format!(
                        "word {off}: OpStore must have at least 3 words (got {wc})"
                    ));
                }
                if let Some(err) = check_any(inst[1], defined, bound, op, off) {
                    return Some(err);
                }
                if let Some(err) = check_any(inst[2], defined, bound, op, off) {
                    return Some(err);
                }
            }
            OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN | OP_PTR_ACCESS_CHAIN => {
                if wc < 4 {
                    return Some(format!(
                        "word {off}: opcode {op} must have at least 4 words (got {wc})"
                    ));
                }
                for &id in &inst[3..] {
                    if let Some(err) = check_any(id, defined, bound, op, off) {
                        return Some(err);
                    }
                }
            }
            OP_FUNCTION_CALL => {
                if wc < 4 {
                    return Some(format!(
                        "word {off}: OpFunctionCall must have at least 4 words (got {wc})"
                    ));
                }
                if let Some(err) =
                    check_kind(inst[3], KIND_FUNC, "function", defined, bound, op, off)
                {
                    return Some(err);
                }
                for &id in &inst[4..] {
                    if let Some(err) = check_any(id, defined, bound, op, off) {
                        return Some(err);
                    }
                }
            }
            OP_PHI => {
                if !(wc - 3).is_multiple_of(2) {
                    return Some(format!(
                        "word {off}: OpPhi has odd operand count ({} words after result ID)",
                        wc - 3
                    ));
                }
                for &pair in inst[3..].as_chunks::<2>().0 {
                    if let Some(err) = check_any(pair[0], defined, bound, op, off) {
                        return Some(err);
                    }
                    if let Some(err) =
                        check_kind(pair[1], KIND_LABEL, "label", defined, bound, op, off)
                    {
                        return Some(err);
                    }
                }
            }
            OP_BITCAST | OP_COPY_OBJECT => {
                if wc != 4 {
                    return Some(format!(
                        "word {off}: opcode {op} must have 4 words (got {wc})"
                    ));
                }
                if let Some(err) = check_any(inst[3], defined, bound, op, off) {
                    return Some(err);
                }
            }
            OP_COMPOSITE_CONSTRUCT => {
                for &id in &inst[3..] {
                    if let Some(err) = check_any(id, defined, bound, op, off) {
                        return Some(err);
                    }
                }
            }
            OP_COMPOSITE_EXTRACT => {
                if wc < 4 {
                    return Some(format!(
                        "word {off}: OpCompositeExtract must have at least 4 words (got {wc})"
                    ));
                }
                if let Some(err) = check_any(inst[3], defined, bound, op, off) {
                    return Some(err);
                }
            }
            OP_COMPOSITE_INSERT => {
                if wc < 5 {
                    return Some(format!(
                        "word {off}: OpCompositeInsert must have at least 5 words (got {wc})"
                    ));
                }
                if let Some(err) = check_any(inst[3], defined, bound, op, off) {
                    return Some(err);
                }
                if let Some(err) = check_any(inst[4], defined, bound, op, off) {
                    return Some(err);
                }
            }
            OP_VECTOR_SHUFFLE => {
                if wc < 5 {
                    return Some(format!(
                        "word {off}: OpVectorShuffle must have at least 5 words (got {wc})"
                    ));
                }
                if let Some(err) = check_any(inst[3], defined, bound, op, off) {
                    return Some(err);
                }
                if let Some(err) = check_any(inst[4], defined, bound, op, off) {
                    return Some(err);
                }
            }
            OP_EXT_INST => {
                if wc < 5 {
                    return Some(format!(
                        "word {off}: OpExtInst must have at least 5 words (got {wc})"
                    ));
                }
                if let Some(err) = check_any(inst[3], defined, bound, op, off) {
                    return Some(err);
                }
            }
            87..=99 => {
                if let Some(mask_idx) = image_operands_mask_at(op) {
                    let first_id = if op == OP_IMAGE_WRITE { 1 } else { 3 };
                    for &id in &inst[first_id..mask_idx] {
                        if let Some(err) = check_any(id, defined, bound, op, off) {
                            return Some(err);
                        }
                    }
                    if wc > mask_idx {
                        for &id in &inst[mask_idx + 1..] {
                            if let Some(err) = check_any(id, defined, bound, op, off) {
                                return Some(err);
                            }
                        }
                    }
                }
            }
            _ => {}
        }

        off += wc;
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consts::{
        CAP_FLOAT64, OP_CONSTANT, OP_IMAGE_FETCH, OP_TYPE_FLOAT, OP_TYPE_FUNCTION, OP_TYPE_IMAGE,
        OP_TYPE_POINTER, OP_TYPE_VECTOR, OP_TYPE_VOID, SC_UNIFORM_CONSTANT,
    };
    use crate::ir::{lit_string, op_word};

    fn pack_header(magic: u32, version: u32, bound: u32, schema: u32, ins: &[&[u32]]) -> Vec<u8> {
        let mut words = vec![magic, version, 0, bound, schema];
        for x in ins {
            words.extend_from_slice(x);
        }
        let mut out = Vec::with_capacity(words.len() * 4);
        for w in words {
            out.extend_from_slice(&w.to_le_bytes());
        }
        out
    }

    fn pack_spv(bound: u32, ins: &[&[u32]]) -> Vec<u8> {
        pack_header(MAGIC, 0x0001_0300, bound, 0, ins)
    }

    fn entry_point(exec_model: u32, func_id: u32, name: &str, iface: &[u32]) -> Vec<u32> {
        let s = lit_string(name);
        let mut ep = Vec::with_capacity(3 + s.len() + iface.len());
        ep.push(op_word(3 + s.len() + iface.len(), OP_ENTRY_POINT));
        ep.push(exec_model);
        ep.push(func_id);
        ep.extend_from_slice(&s);
        ep.extend_from_slice(iface);
        ep
    }

    #[test]
    fn accepts_minimal_compute_and_fragment_modules() {
        let ep_cs = entry_point(5, 1, "main", &[]);
        let cs = pack_spv(
            5,
            &[
                &[op_word(2, OP_CAPABILITY), 1],
                &[op_word(3, OP_MEMORY_MODEL), 0, 1],
                &ep_cs,
                &[op_word(2, OP_TYPE_VOID), 2],
                &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
                &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
                &[op_word(2, OP_LABEL), 4],
                &[op_word(1, OP_RETURN)],
                &[op_word(1, OP_FUNCTION_END)],
            ],
        );
        assert_eq!(verify_fast(&cs), None);

        let ep_ps = entry_point(4, 1, "main", &[]);
        let ps = pack_spv(
            5,
            &[
                &[op_word(2, OP_CAPABILITY), 1],
                &[op_word(3, OP_MEMORY_MODEL), 0, 1],
                &ep_ps,
                &[op_word(3, OP_EXECUTION_MODE), 1, 7], // OriginUpperLeft
                &[op_word(2, OP_TYPE_VOID), 2],
                &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
                &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
                &[op_word(2, OP_LABEL), 4],
                &[op_word(1, OP_KILL)],
                &[op_word(1, OP_FUNCTION_END)],
            ],
        );
        assert_eq!(verify_fast(&ps), None);
    }

    #[test]
    fn rejects_corrupted_headers() {
        assert!(verify_fast(&[]).is_some());
        assert!(verify_fast(&[0u8; 19]).is_some());
        assert!(verify_fast(&[0u8; 21]).is_some());

        let ep = entry_point(5, 1, "main", &[]);
        let body: [&[u32]; 8] = [
            &[op_word(2, OP_CAPABILITY), 1],
            &[op_word(3, OP_MEMORY_MODEL), 0, 1],
            &ep,
            &[op_word(2, OP_TYPE_VOID), 2],
            &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
            &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
            &[op_word(2, OP_LABEL), 4],
            &[op_word(1, OP_RETURN)],
        ];
        // Bad magic
        assert!(verify_fast(&pack_header(0xdead_beef, 0x0001_0300, 5, 0, &body)).is_some());
        // Bad version (major 2)
        assert!(verify_fast(&pack_header(MAGIC, 0x0002_0000, 5, 0, &body)).is_some());
        // Bad version (minor 7)
        assert!(verify_fast(&pack_header(MAGIC, 0x0001_0700, 5, 0, &body)).is_some());
        // Bad version (non-zero reserved byte)
        assert!(verify_fast(&pack_header(MAGIC, 0x0001_0301, 5, 0, &body)).is_some());
        // Zero bound
        assert!(verify_fast(&pack_header(MAGIC, 0x0001_0300, 0, 0, &body)).is_some());
        // Bound > SPV_MAX_BOUND
        assert!(verify_fast(&pack_header(
            MAGIC,
            0x0001_0300,
            SPV_MAX_BOUND + 1,
            0,
            &body
        ))
        .is_some());
        // Non-zero schema
        assert!(verify_fast(&pack_header(MAGIC, 0x0001_0300, 5, 1, &body)).is_some());
    }

    #[test]
    fn rejects_corrupted_framing() {
        // Zero word count
        let bad0 = pack_spv(5, &[&[OP_CAPABILITY]]);
        assert!(verify_fast(&bad0).is_some());

        // Truncated instruction
        let trunc = pack_spv(5, &[&[op_word(10, OP_CAPABILITY), 1]]);
        assert!(verify_fast(&trunc).is_some());
    }

    #[test]
    fn rejects_structural_violations() {
        let ep = entry_point(5, 1, "main", &[]);

        // Missing OpMemoryModel
        let no_mm = pack_spv(
            5,
            &[
                &[op_word(2, OP_CAPABILITY), 1],
                &ep,
                &[op_word(2, OP_TYPE_VOID), 2],
                &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
                &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
                &[op_word(2, OP_LABEL), 4],
                &[op_word(1, OP_RETURN)],
                &[op_word(1, OP_FUNCTION_END)],
            ],
        );
        assert!(verify_fast(&no_mm).is_some());

        // Missing OpEntryPoint
        let no_ep = pack_spv(
            5,
            &[
                &[op_word(2, OP_CAPABILITY), 1],
                &[op_word(3, OP_MEMORY_MODEL), 0, 1],
                &[op_word(2, OP_TYPE_VOID), 2],
                &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
                &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
                &[op_word(2, OP_LABEL), 4],
                &[op_word(1, OP_RETURN)],
                &[op_word(1, OP_FUNCTION_END)],
            ],
        );
        assert!(verify_fast(&no_ep).is_some());

        // Unclosed OpFunction (missing OpFunctionEnd)
        let unclosed = pack_spv(
            5,
            &[
                &[op_word(2, OP_CAPABILITY), 1],
                &[op_word(3, OP_MEMORY_MODEL), 0, 1],
                &ep,
                &[op_word(2, OP_TYPE_VOID), 2],
                &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
                &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
                &[op_word(2, OP_LABEL), 4],
                &[op_word(1, OP_RETURN)],
            ],
        );
        assert!(verify_fast(&unclosed).is_some());

        // Nested OpFunction
        let nested = pack_spv(
            7,
            &[
                &[op_word(2, OP_CAPABILITY), 1],
                &[op_word(3, OP_MEMORY_MODEL), 0, 1],
                &ep,
                &[op_word(2, OP_TYPE_VOID), 2],
                &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
                &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
                &[op_word(2, OP_LABEL), 4],
                &[op_word(5, OP_FUNCTION), 2, 5, 0, 3],
                &[op_word(1, OP_FUNCTION_END)],
                &[op_word(1, OP_RETURN)],
                &[op_word(1, OP_FUNCTION_END)],
            ],
        );
        assert!(verify_fast(&nested).is_some());

        // Block without terminator
        let no_term = pack_spv(
            6,
            &[
                &[op_word(2, OP_CAPABILITY), 1],
                &[op_word(3, OP_MEMORY_MODEL), 0, 1],
                &ep,
                &[op_word(2, OP_TYPE_VOID), 2],
                &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
                &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
                &[op_word(2, OP_LABEL), 4],
                &[op_word(2, OP_LABEL), 5],
                &[op_word(1, OP_RETURN)],
                &[op_word(1, OP_FUNCTION_END)],
            ],
        );
        assert!(verify_fast(&no_term).is_some());

        // OpCapability inside OpFunction
        let cap_in_fn = pack_spv(
            5,
            &[
                &[op_word(2, OP_CAPABILITY), 1],
                &[op_word(3, OP_MEMORY_MODEL), 0, 1],
                &ep,
                &[op_word(2, OP_TYPE_VOID), 2],
                &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
                &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
                &[op_word(2, OP_LABEL), 4],
                &[op_word(2, OP_CAPABILITY), 1],
                &[op_word(1, OP_RETURN)],
                &[op_word(1, OP_FUNCTION_END)],
            ],
        );
        assert!(verify_fast(&cap_in_fn).is_some());

        // Non-SC_FUNCTION OpVariable inside OpFunction
        let global_var_in_fn = pack_spv(
            8,
            &[
                &[op_word(2, OP_CAPABILITY), 1],
                &[op_word(3, OP_MEMORY_MODEL), 0, 1],
                &ep,
                &[op_word(2, OP_TYPE_VOID), 2],
                &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
                &[op_word(4, OP_TYPE_INT), 4, 32, 0],
                &[op_word(4, OP_TYPE_POINTER), 5, 6, 4], // Private
                &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
                &[op_word(2, OP_LABEL), 6],
                &[op_word(4, OP_VARIABLE), 5, 7, 6], // Private inside function
                &[op_word(1, OP_RETURN)],
                &[op_word(1, OP_FUNCTION_END)],
            ],
        );
        assert!(verify_fast(&global_var_in_fn).is_some());

        // Global OpVariable after OpFunction
        let global_var_after_fn = pack_spv(
            8,
            &[
                &[op_word(2, OP_CAPABILITY), 1],
                &[op_word(3, OP_MEMORY_MODEL), 0, 1],
                &ep,
                &[op_word(2, OP_TYPE_VOID), 2],
                &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
                &[op_word(4, OP_TYPE_INT), 4, 32, 0],
                &[op_word(4, OP_TYPE_POINTER), 5, 6, 4],
                &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
                &[op_word(2, OP_LABEL), 6],
                &[op_word(1, OP_RETURN)],
                &[op_word(1, OP_FUNCTION_END)],
                &[op_word(4, OP_VARIABLE), 5, 7, 6],
            ],
        );
        assert!(verify_fast(&global_var_after_fn).is_some());

        // OpPhi with odd operand count
        let odd_phi = pack_spv(
            9,
            &[
                &[op_word(2, OP_CAPABILITY), 1],
                &[op_word(3, OP_MEMORY_MODEL), 0, 1],
                &ep,
                &[op_word(2, OP_TYPE_VOID), 2],
                &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
                &[op_word(4, OP_TYPE_INT), 4, 32, 0],
                &[op_word(4, OP_CONSTANT), 4, 5, 0],
                &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
                &[op_word(2, OP_LABEL), 6],
                &[op_word(2, OP_BRANCH), 7],
                &[op_word(2, OP_LABEL), 7],
                &[op_word(4, OP_PHI), 4, 8, 5], // missing parent label (odd count 1)
                &[op_word(1, OP_RETURN)],
                &[op_word(1, OP_FUNCTION_END)],
            ],
        );
        assert!(verify_fast(&odd_phi).is_some());
    }

    #[test]
    fn rejects_ssa_id_errors() {
        let ep = entry_point(5, 1, "main", &[]);

        // result_id == 0
        let id_zero = pack_spv(
            5,
            &[
                &[op_word(2, OP_CAPABILITY), 1],
                &[op_word(3, OP_MEMORY_MODEL), 0, 1],
                &ep,
                &[op_word(2, OP_TYPE_VOID), 0],
                &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
                &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
                &[op_word(2, OP_LABEL), 4],
                &[op_word(1, OP_RETURN)],
                &[op_word(1, OP_FUNCTION_END)],
            ],
        );
        assert!(verify_fast(&id_zero).is_some());

        // result_id >= bound
        let id_oob = pack_spv(
            5,
            &[
                &[op_word(2, OP_CAPABILITY), 1],
                &[op_word(3, OP_MEMORY_MODEL), 0, 1],
                &ep,
                &[op_word(2, OP_TYPE_VOID), 2],
                &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
                &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
                &[op_word(2, OP_LABEL), 5], // == bound
                &[op_word(1, OP_RETURN)],
                &[op_word(1, OP_FUNCTION_END)],
            ],
        );
        assert!(verify_fast(&id_oob).is_some());

        // Duplicate result_id
        let dup = pack_spv(
            6,
            &[
                &[op_word(2, OP_CAPABILITY), 1],
                &[op_word(3, OP_MEMORY_MODEL), 0, 1],
                &ep,
                &[op_word(2, OP_TYPE_VOID), 2],
                &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
                &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
                &[op_word(2, OP_LABEL), 4],
                &[op_word(2, OP_BRANCH), 4],
                &[op_word(2, OP_LABEL), 4], // duplicate %4
                &[op_word(1, OP_RETURN)],
                &[op_word(1, OP_FUNCTION_END)],
            ],
        );
        assert!(verify_fast(&dup).is_some());

        // OpBranch to undefined label
        let bad_br = pack_spv(
            6,
            &[
                &[op_word(2, OP_CAPABILITY), 1],
                &[op_word(3, OP_MEMORY_MODEL), 0, 1],
                &ep,
                &[op_word(2, OP_TYPE_VOID), 2],
                &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
                &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
                &[op_word(2, OP_LABEL), 4],
                &[op_word(2, OP_BRANCH), 5], // %5 undefined
                &[op_word(1, OP_FUNCTION_END)],
            ],
        );
        assert!(verify_fast(&bad_br).is_some());

        // OpLoad from undefined pointer
        let bad_load = pack_spv(
            9,
            &[
                &[op_word(2, OP_CAPABILITY), 1],
                &[op_word(3, OP_MEMORY_MODEL), 0, 1],
                &ep,
                &[op_word(2, OP_TYPE_VOID), 2],
                &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
                &[op_word(4, OP_TYPE_INT), 4, 32, 0],
                &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
                &[op_word(2, OP_LABEL), 5],
                &[op_word(4, OP_LOAD), 4, 6, 7], // %7 undefined
                &[op_word(1, OP_RETURN)],
                &[op_word(1, OP_FUNCTION_END)],
            ],
        );
        assert!(verify_fast(&bad_load).is_some());

        // OpEntryPoint targeting undefined function
        let ep_bad = entry_point(5, 9, "main", &[]);
        let bad_ep = pack_spv(
            10,
            &[
                &[op_word(2, OP_CAPABILITY), 1],
                &[op_word(3, OP_MEMORY_MODEL), 0, 1],
                &ep_bad,
                &[op_word(2, OP_TYPE_VOID), 2],
                &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
                &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
                &[op_word(2, OP_LABEL), 4],
                &[op_word(1, OP_RETURN)],
                &[op_word(1, OP_FUNCTION_END)],
            ],
        );
        assert!(verify_fast(&bad_ep).is_some());

        // result_type is not a type (uses constant %5 as result_type)
        let bad_rty = pack_spv(
            10,
            &[
                &[op_word(2, OP_CAPABILITY), 1],
                &[op_word(3, OP_MEMORY_MODEL), 0, 1],
                &ep,
                &[op_word(2, OP_TYPE_VOID), 2],
                &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
                &[op_word(4, OP_TYPE_INT), 4, 32, 0],
                &[op_word(4, OP_CONSTANT), 4, 5, 0],
                &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
                &[op_word(2, OP_LABEL), 6],
                &[op_word(4, OP_COPY_OBJECT), 5, 7, 5], // %5 is not a type
                &[op_word(1, OP_RETURN)],
                &[op_word(1, OP_FUNCTION_END)],
            ],
        );
        assert!(verify_fast(&bad_rty).is_some());
    }

    #[test]
    fn rejects_corrupted_image_operands_mask_regression_48122801() {
        let ep = entry_point(5, 1, "main", &[]);
        let build_fetch = |fetch: &[u32]| {
            pack_spv(
                20,
                &[
                    &[op_word(2, OP_CAPABILITY), 1],
                    &[op_word(3, OP_MEMORY_MODEL), 0, 1],
                    &ep,
                    &[op_word(2, OP_TYPE_VOID), 2],
                    &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
                    &[op_word(3, OP_TYPE_FLOAT), 4, 32],
                    &[op_word(4, OP_TYPE_VECTOR), 5, 4, 4],
                    &[op_word(4, OP_TYPE_INT), 6, 32, 0],
                    &[op_word(4, OP_TYPE_VECTOR), 7, 6, 2],
                    &[op_word(9, OP_TYPE_IMAGE), 8, 4, 1, 0, 0, 1, 1, 0],
                    &[op_word(4, OP_TYPE_POINTER), 9, SC_UNIFORM_CONSTANT, 8],
                    &[op_word(4, OP_VARIABLE), 9, 10, SC_UNIFORM_CONSTANT],
                    &[op_word(4, OP_CONSTANT), 6, 11, 0],
                    &[op_word(5, OP_CONSTANT_COMPOSITE), 7, 12, 11, 11],
                    &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
                    &[op_word(2, OP_LABEL), 13],
                    &[op_word(4, OP_LOAD), 8, 14, 10],
                    fetch,
                    &[op_word(1, OP_RETURN)],
                    &[op_word(1, OP_FUNCTION_END)],
                ],
            )
        };
        const OP_CONSTANT_COMPOSITE: u32 = 44;

        // Valid OpImageFetch with Sample (0x40) + 1 sample ID operand
        let good = build_fetch(&[op_word(7, OP_IMAGE_FETCH), 5, 15, 14, 12, 0x40, 11]);
        assert_eq!(verify_fast(&good), None);

        // Regression 48122801: corrupted ImageOperandsMask 0x05f3 with only 1 operand
        let bad_48122801 = build_fetch(&[op_word(7, OP_IMAGE_FETCH), 5, 15, 14, 12, 0x05f3, 11]);
        assert!(verify_fast(&bad_48122801).is_some());

        // Illegal mask bit outside SPIR-V 1.6 (bit 0x8000)
        let bad_bit = build_fetch(&[op_word(6, OP_IMAGE_FETCH), 5, 15, 14, 12, 0x8000]);
        assert!(verify_fast(&bad_bit).is_some());

        // Sample (0x40) missing its operand
        let short_sample = build_fetch(&[op_word(6, OP_IMAGE_FETCH), 5, 15, 14, 12, 0x40]);
        assert!(verify_fast(&short_sample).is_some());

        // Sample (0x40) with an extra trailing operand
        let long_sample = build_fetch(&[op_word(8, OP_IMAGE_FETCH), 5, 15, 14, 12, 0x40, 11, 11]);
        assert!(verify_fast(&long_sample).is_some());
    }

    #[test]
    fn accepts_edge_case_valid_constructs_without_false_positives() {
        const OP_CONSTANT_COMPOSITE: u32 = 44;
        const OP_DEMOTE_TO_HELPER_INVOCATION: u32 = 5380;

        let ep = entry_point(4, 1, "main", &[]);
        let spv = pack_spv(
            40,
            &[
                &[op_word(2, OP_CAPABILITY), 1],
                &[op_word(2, OP_CAPABILITY), CAP_FLOAT64],
                &[op_word(3, OP_MEMORY_MODEL), 0, 1],
                &ep,
                &[op_word(3, OP_EXECUTION_MODE), 1, 7],
                &[op_word(2, OP_TYPE_VOID), 2],
                &[op_word(4, OP_TYPE_INT), 4, 32, 0],
                &[op_word(4, OP_TYPE_INT), 5, 64, 0],
                &[op_word(3, OP_TYPE_FLOAT), 6, 32],
                &[op_word(4, OP_TYPE_VECTOR), 7, 6, 4],
                &[op_word(4, OP_TYPE_VECTOR), 8, 4, 2],
                &[op_word(9, OP_TYPE_IMAGE), 9, 6, 1, 0, 0, 1, 1, 0],
                &[op_word(4, OP_TYPE_POINTER), 10, SC_UNIFORM_CONSTANT, 9],
                &[op_word(3, OP_TYPE_FORWARD_POINTER), 11, 5349],
                &[op_word(4, OP_TYPE_POINTER), 11, 5349, 4],
                &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
                &[op_word(5, OP_TYPE_FUNCTION), 12, 2, 4, 5],
                &[op_word(4, OP_VARIABLE), 10, 13, SC_UNIFORM_CONSTANT],
                &[op_word(4, OP_CONSTANT), 4, 14, 0x1234_5678], // literal value, not SSA ID
                &[op_word(4, OP_CONSTANT), 6, 15, 0x3f80_0000],
                &[op_word(7, OP_CONSTANT_COMPOSITE), 7, 16, 15, 15, 15, 15],
                &[op_word(5, OP_CONSTANT_COMPOSITE), 8, 17, 14, 14],
                &[op_word(4, OP_TYPE_POINTER), 18, SC_FUNCTION, 4],
                // Helper function with 32-bit and 64-bit OpFunctionParameter + 32-bit & 64-bit OpSwitch
                &[op_word(5, OP_FUNCTION), 2, 20, 0, 12],
                &[op_word(3, OP_FUNCTION_PARAMETER), 4, 21],
                &[op_word(3, OP_FUNCTION_PARAMETER), 5, 22],
                &[op_word(4, OP_LINE), 14, 10, 1],
                &[op_word(2, OP_LABEL), 23],
                &[op_word(1, OP_NO_LINE)],
                &[op_word(4, OP_VARIABLE), 18, 24, SC_FUNCTION],
                &[op_word(5, OP_SWITCH), 21, 25, 99999, 25], // 32-bit selector (1 literal word + label)
                &[op_word(2, OP_LABEL), 25],
                &[op_word(6, OP_SWITCH), 22, 26, 0xaaaa_bbbb, 0xcccc_dddd, 26], // 64-bit selector (2 literal words + label)
                &[op_word(2, OP_LABEL), 26],
                &[op_word(1, OP_RETURN)],
                &[op_word(1, OP_FUNCTION_END)],
                // Entry point with OpDemoteToHelperInvocation (not a terminator!), VectorShuffle,
                // CompositeExtract, OpImageFetch(Sample), OpImageWrite.
                &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
                &[op_word(2, OP_LABEL), 30],
                &[op_word(1, OP_DEMOTE_TO_HELPER_INVOCATION)],
                &[op_word(9, OP_VECTOR_SHUFFLE), 7, 31, 16, 16, 3, 2, 1, 0],
                &[op_word(5, OP_COMPOSITE_EXTRACT), 6, 32, 31, 2],
                &[op_word(4, OP_LOAD), 9, 33, 13],
                &[op_word(7, OP_IMAGE_FETCH), 7, 34, 33, 17, 0x40, 14],
                &[op_word(4, OP_IMAGE_WRITE), 33, 17, 34],
                &[op_word(1, OP_RETURN)],
                &[op_word(1, OP_FUNCTION_END)],
            ],
        );

        let mut scratch = VerifyScratch::default();
        assert_eq!(verify_fast_with_scratch(&spv, &mut scratch), None);
        // Second call reuses scratch cleanly.
        assert_eq!(verify_fast_with_scratch(&spv, &mut scratch), None);
    }

    #[test]
    #[ignore = "set POLAR_VERIFY_FAST_DIR to benchmark/validate a corpus directory of .spv files"]
    fn corpus_dir_zero_false_positives() {
        let dir = std::env::var("POLAR_VERIFY_FAST_DIR")
            .expect("POLAR_VERIFY_FAST_DIR must be set for ignored corpus test");
        let mut files = Vec::new();
        fn collect(p: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for ent in std::fs::read_dir(p).expect("read_dir") {
                let path = ent.expect("entry").path();
                if path.is_dir() {
                    collect(&path, out);
                } else if path.extension().and_then(|s| s.to_str()) == Some("spv") {
                    out.push(path);
                }
            }
        }
        collect(std::path::Path::new(&dir), &mut files);
        files.sort();
        assert!(!files.is_empty(), "no .spv files found under {dir}");

        let payloads: Vec<(std::path::PathBuf, Vec<u8>)> = files
            .into_iter()
            .map(|p| {
                let bytes = std::fs::read(&p).expect("read spv");
                (p, bytes)
            })
            .collect();

        let mut scratch = VerifyScratch::default();
        let start = std::time::Instant::now();
        let mut failures = Vec::new();
        let mut total_bytes = 0usize;
        for (path, bytes) in &payloads {
            total_bytes += bytes.len();
            if let Some(err) = verify_fast_with_scratch(bytes, &mut scratch) {
                failures.push((path.display().to_string(), err));
            }
        }
        let elapsed = start.elapsed();
        eprintln!(
            "verify_fast corpus: {} modules ({:.2} MiB) in {:.2} ms ({:.3} ms/mod), {} failures",
            payloads.len(),
            total_bytes as f64 / (1024.0 * 1024.0),
            elapsed.as_secs_f64() * 1000.0,
            (elapsed.as_secs_f64() * 1000.0) / payloads.len() as f64,
            failures.len(),
        );
        for (p, e) in failures.iter().take(20) {
            eprintln!("  FAIL {p}: {e}");
        }
        assert!(
            failures.is_empty(),
            "{} false positive(s) in corpus {dir}",
            failures.len()
        );
    }
}
