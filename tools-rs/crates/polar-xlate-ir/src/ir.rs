// SPDX-License-Identifier: MIT
//! Intermediate Representation (IR) enums, registers, operands, operations, phi nodes,
//! and texture metadata ported 1:1 from `IntermediateRepresentation/*.cs` and `Decoders/Register*.cs`.

use std::collections::BTreeSet;
use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign, Not};

use crate::flags::SamplerType;
use crate::small_list::SmallInlineVec;
use crate::types::TextureFormat;
use crate::{BlockId, NodeId, OperandId};

/// IR boolean constants (`IrConsts.cs`).
pub mod ir_consts {
    pub const FALSE: i32 = 0;
    pub const TRUE: i32 = -1;
}

/// Guest register bank limits and special register indices (`Decoders/RegisterConsts.cs`).
pub mod register_consts {
    pub const GPRS_COUNT: i32 = 255;
    pub const PREDS_COUNT: i32 = 7;
    pub const FLAGS_COUNT: i32 = 4;
    pub const UNIFORMS_COUNT: i32 = 63;
    pub const UNIFORM_PREDS_COUNT: i32 = 7;

    pub const REGISTER_ZERO_INDEX: i32 = GPRS_COUNT;
    pub const PREDICATE_TRUE_INDEX: i32 = PREDS_COUNT;
    pub const UNIFORM_ZERO_INDEX: i32 = UNIFORMS_COUNT;
    pub const UNIFORM_PREDICATE_TRUE_INDEX: i32 = UNIFORM_PREDS_COUNT;
}

/// Guest register bank kind (`Decoders/RegisterType.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(i32)]
pub enum RegisterType {
    Flag = 0,
    Gpr = 1,
    Predicate = 2,
    /// Ampere uniform registers `UR0..UR62` (`UR63 = URZ` reads as zero).
    Uniform = 3,
    /// Ampere uniform predicates `UP0..UP6` (`UP7 = UPT` reads as true).
    UniformPredicate = 4,
    /// Ampere frontend deferred register writes within one block (`Translator.EmitOpsAmpere`).
    Shadow = 5,
}

impl RegisterType {
    #[inline]
    pub const fn from_i32(raw: i32) -> Option<Self> {
        match raw {
            0 => Some(Self::Flag),
            1 => Some(Self::Gpr),
            2 => Some(Self::Predicate),
            3 => Some(Self::Uniform),
            4 => Some(Self::UniformPredicate),
            5 => Some(Self::Shadow),
            _ => None,
        }
    }
}

/// Guest register identifier (`Decoders/Register.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Register {
    pub index: i32,
    pub ty: RegisterType,
}

impl Register {
    #[inline]
    pub const fn new(index: i32, ty: RegisterType) -> Self {
        Self { index, ty }
    }

    #[inline]
    pub const fn is_rz(self) -> bool {
        matches!(self.ty, RegisterType::Gpr) && self.index == register_consts::REGISTER_ZERO_INDEX
    }

    #[inline]
    pub const fn is_pt(self) -> bool {
        matches!(self.ty, RegisterType::Predicate)
            && self.index == register_consts::PREDICATE_TRUE_INDEX
    }

    #[inline]
    pub const fn is_urz(self) -> bool {
        matches!(self.ty, RegisterType::Uniform)
            && self.index == register_consts::UNIFORM_ZERO_INDEX
    }

    #[inline]
    pub const fn is_upt(self) -> bool {
        matches!(self.ty, RegisterType::UniformPredicate)
            && self.index == register_consts::UNIFORM_PREDICATE_TRUE_INDEX
    }
}

/// IR instruction opcode with `FP32` / `FP64` precision modifier bits (`Instruction.cs`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct Instruction(pub u32);

impl Instruction {
    pub const ABSOLUTE: Self = Self(1);
    pub const ADD: Self = Self(2);
    pub const ATOMIC_ADD: Self = Self(3);
    pub const ATOMIC_AND: Self = Self(4);
    pub const ATOMIC_COMPARE_AND_SWAP: Self = Self(5);
    pub const ATOMIC_MIN_S32: Self = Self(6);
    pub const ATOMIC_MIN_U32: Self = Self(7);
    pub const ATOMIC_MAX_S32: Self = Self(8);
    pub const ATOMIC_MAX_U32: Self = Self(9);
    pub const ATOMIC_OR: Self = Self(10);
    pub const ATOMIC_SWAP: Self = Self(11);
    pub const ATOMIC_XOR: Self = Self(12);
    pub const BALLOT: Self = Self(13);
    pub const BARRIER: Self = Self(14);
    pub const BIT_COUNT: Self = Self(15);
    pub const BITFIELD_EXTRACT_S32: Self = Self(16);
    pub const BITFIELD_EXTRACT_U32: Self = Self(17);
    pub const BITFIELD_INSERT: Self = Self(18);
    pub const BITFIELD_REVERSE: Self = Self(19);
    pub const BITWISE_AND: Self = Self(20);
    pub const BITWISE_EXCLUSIVE_OR: Self = Self(21);
    pub const BITWISE_NOT: Self = Self(22);
    pub const BITWISE_OR: Self = Self(23);
    pub const BRANCH: Self = Self(24);
    pub const BRANCH_IF_FALSE: Self = Self(25);
    pub const BRANCH_IF_TRUE: Self = Self(26);
    pub const CALL: Self = Self(27);
    pub const CEILING: Self = Self(28);
    pub const CLAMP: Self = Self(29);
    pub const CLAMP_U32: Self = Self(30);
    pub const COMMENT: Self = Self(31);
    pub const COMPARE_EQUAL: Self = Self(32);
    pub const COMPARE_GREATER: Self = Self(33);
    pub const COMPARE_GREATER_OR_EQUAL: Self = Self(34);
    pub const COMPARE_GREATER_OR_EQUAL_U32: Self = Self(35);
    pub const COMPARE_GREATER_U32: Self = Self(36);
    pub const COMPARE_LESS: Self = Self(37);
    pub const COMPARE_LESS_OR_EQUAL: Self = Self(38);
    pub const COMPARE_LESS_OR_EQUAL_U32: Self = Self(39);
    pub const COMPARE_LESS_U32: Self = Self(40);
    pub const COMPARE_NOT_EQUAL: Self = Self(41);
    pub const CONDITIONAL_SELECT: Self = Self(42);
    pub const CONVERT_FP32_TO_FP64: Self = Self(43);
    pub const CONVERT_FP64_TO_FP32: Self = Self(44);
    pub const CONVERT_FP32_TO_S32: Self = Self(45);
    pub const CONVERT_FP32_TO_U32: Self = Self(46);
    pub const CONVERT_FP64_TO_S32: Self = Self(47);
    pub const CONVERT_FP64_TO_U32: Self = Self(48);
    pub const CONVERT_S32_TO_FP32: Self = Self(49);
    pub const CONVERT_S32_TO_FP64: Self = Self(50);
    pub const CONVERT_U32_TO_FP32: Self = Self(51);
    pub const CONVERT_U32_TO_FP64: Self = Self(52);
    pub const COPY: Self = Self(53);
    pub const COSINE: Self = Self(54);
    pub const DDX: Self = Self(55);
    pub const DDY: Self = Self(56);
    pub const DISCARD: Self = Self(57);
    pub const DIVIDE: Self = Self(58);
    pub const EMIT_VERTEX: Self = Self(59);
    pub const END_PRIMITIVE: Self = Self(60);
    pub const EXPONENT_B2: Self = Self(61);
    pub const FSI_BEGIN: Self = Self(62);
    pub const FSI_END: Self = Self(63);
    pub const FIND_LSB: Self = Self(64);
    pub const FIND_MSB_S32: Self = Self(65);
    pub const FIND_MSB_U32: Self = Self(66);
    pub const FLOOR: Self = Self(67);
    pub const FUSED_MULTIPLY_ADD: Self = Self(68);
    pub const GROUP_MEMORY_BARRIER: Self = Self(69);
    pub const IMAGE_LOAD: Self = Self(70);
    pub const IMAGE_STORE: Self = Self(71);
    pub const IMAGE_ATOMIC: Self = Self(72);
    pub const IS_NAN: Self = Self(73);
    pub const LOAD: Self = Self(74);
    pub const LOD: Self = Self(75);
    pub const LOGARITHM_B2: Self = Self(76);
    pub const LOGICAL_AND: Self = Self(77);
    pub const LOGICAL_EXCLUSIVE_OR: Self = Self(78);
    pub const LOGICAL_NOT: Self = Self(79);
    pub const LOGICAL_OR: Self = Self(80);
    pub const LOOP_BREAK: Self = Self(81);
    pub const LOOP_CONTINUE: Self = Self(82);
    pub const MARK_LABEL: Self = Self(83);
    pub const MAXIMUM: Self = Self(84);
    pub const MAXIMUM_U32: Self = Self(85);
    pub const MEMORY_BARRIER: Self = Self(86);
    pub const MINIMUM: Self = Self(87);
    pub const MINIMUM_U32: Self = Self(88);
    pub const MODULO: Self = Self(89);
    pub const MULTIPLY: Self = Self(90);
    pub const MULTIPLY_HIGH_S32: Self = Self(91);
    pub const MULTIPLY_HIGH_U32: Self = Self(92);
    pub const NEGATE: Self = Self(93);
    pub const PACK_DOUBLE_2X32: Self = Self(94);
    pub const PACK_HALF_2X16: Self = Self(95);
    pub const RECIPROCAL_SQUARE_ROOT: Self = Self(96);
    pub const RETURN: Self = Self(97);
    pub const ROUND: Self = Self(98);
    pub const SHIFT_LEFT: Self = Self(99);
    pub const SHIFT_RIGHT_S32: Self = Self(100);
    pub const SHIFT_RIGHT_U32: Self = Self(101);
    pub const SHUFFLE: Self = Self(102);
    pub const SHUFFLE_DOWN: Self = Self(103);
    pub const SHUFFLE_UP: Self = Self(104);
    pub const SHUFFLE_XOR: Self = Self(105);
    pub const SINE: Self = Self(106);
    pub const SQUARE_ROOT: Self = Self(107);
    pub const STORE: Self = Self(108);
    pub const SUBTRACT: Self = Self(109);
    pub const SWIZZLE_ADD: Self = Self(110);
    pub const TEXTURE_SAMPLE: Self = Self(111);
    pub const TEXTURE_QUERY_SAMPLES: Self = Self(112);
    pub const TEXTURE_QUERY_SIZE: Self = Self(113);
    pub const TRUNCATE: Self = Self(114);
    pub const UNPACK_DOUBLE_2X32: Self = Self(115);
    pub const UNPACK_HALF_2X16: Self = Self(116);
    pub const VECTOR_EXTRACT: Self = Self(117);
    pub const VOTE_ALL: Self = Self(118);
    pub const VOTE_ALL_EQUAL: Self = Self(119);
    pub const VOTE_ANY: Self = Self(120);
    /// `nxnative:` Ampere HMMA.16816 with an f16 accumulator, lowered by `TensorPass`.
    pub const MATRIX_MULTIPLY_ADD: Self = Self(121);
    /// `nxnative:` Barrier for lanes of one subgroup (`TensorPass`).
    pub const SUBGROUP_BARRIER: Self = Self(122);
    /// `nxnative:` Ampere LDSM in a compute shader, lowered by `TensorPass`.
    pub const MATRIX_LOAD: Self = Self(123);
    /// `nxnative:` Ampere `MUFU.TANH` (`InstEmitAmpereAlu.AMufu`).
    pub const HYPERBOLIC_TANGENT: Self = Self(124);

    pub const COUNT: u32 = 125;

    pub const FP32: Self = Self(1 << 16);
    pub const FP64: Self = Self(1 << 17);
    pub const MASK: Self = Self(0xffff);

    #[inline]
    pub const fn bits(self) -> u32 {
        self.0
    }

    #[inline]
    pub const fn base(self) -> Self {
        Self(self.0 & Self::MASK.0)
    }

    #[inline]
    pub const fn is_fp32(self) -> bool {
        (self.0 & Self::FP32.0) != 0
    }

    #[inline]
    pub const fn is_fp64(self) -> bool {
        (self.0 & Self::FP64.0) != 0
    }

    #[inline]
    pub const fn is_atomic(self) -> bool {
        matches!(
            self.base(),
            Self::ATOMIC_ADD
                | Self::ATOMIC_AND
                | Self::ATOMIC_COMPARE_AND_SWAP
                | Self::ATOMIC_MAX_S32
                | Self::ATOMIC_MAX_U32
                | Self::ATOMIC_MIN_S32
                | Self::ATOMIC_MIN_U32
                | Self::ATOMIC_OR
                | Self::ATOMIC_SWAP
                | Self::ATOMIC_XOR
        )
    }

    #[inline]
    pub const fn is_comparison(self) -> bool {
        matches!(
            self.base(),
            Self::COMPARE_EQUAL
                | Self::COMPARE_GREATER
                | Self::COMPARE_GREATER_OR_EQUAL
                | Self::COMPARE_GREATER_OR_EQUAL_U32
                | Self::COMPARE_GREATER_U32
                | Self::COMPARE_LESS
                | Self::COMPARE_LESS_OR_EQUAL
                | Self::COMPARE_LESS_OR_EQUAL_U32
                | Self::COMPARE_LESS_U32
                | Self::COMPARE_NOT_EQUAL
        )
    }

    #[inline]
    pub const fn is_texture_query(self) -> bool {
        matches!(
            self.base(),
            Self::LOD | Self::TEXTURE_QUERY_SAMPLES | Self::TEXTURE_QUERY_SIZE
        )
    }

    #[inline]
    pub const fn is_image(self) -> bool {
        matches!(
            self.base(),
            Self::IMAGE_ATOMIC | Self::IMAGE_LOAD | Self::IMAGE_STORE
        )
    }

    #[inline]
    pub const fn is_image_store(self) -> bool {
        matches!(self.base(), Self::IMAGE_ATOMIC | Self::IMAGE_STORE)
    }

    /// Return `true` for basic-block terminating control-flow instructions (`BasicBlock.IsControlFlowInst`).
    #[inline]
    pub const fn is_control_flow(self) -> bool {
        matches!(
            self,
            Self::BRANCH
                | Self::BRANCH_IF_FALSE
                | Self::BRANCH_IF_TRUE
                | Self::DISCARD
                | Self::RETURN
        )
    }

    /// Lower an FP64 instruction or conversion to its FP32 equivalent (`Operation.TurnDoubleIntoFloat`).
    #[inline]
    pub const fn turn_double_into_float(self) -> Self {
        if (self.0 & !Self::MASK.0) == Self::FP64.0 {
            Self((self.0 & Self::MASK.0) | Self::FP32.0)
        } else {
            match self {
                Self::CONVERT_FP32_TO_FP64 | Self::CONVERT_FP64_TO_FP32 => Self::COPY,
                Self::CONVERT_FP64_TO_S32 => Self::CONVERT_FP32_TO_S32,
                Self::CONVERT_FP64_TO_U32 => Self::CONVERT_FP32_TO_U32,
                Self::CONVERT_S32_TO_FP64 => Self::CONVERT_S32_TO_FP32,
                Self::CONVERT_U32_TO_FP64 => Self::CONVERT_U32_TO_FP32,
                _ => self,
            }
        }
    }
}

impl BitOr for Instruction {
    type Output = Self;
    #[inline]
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitAnd for Instruction {
    type Output = Self;
    #[inline]
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

impl Not for Instruction {
    type Output = Self;
    #[inline]
    fn not(self) -> Self {
        Self(!self.0)
    }
}

/// Built-in and user-defined shader I/O variables (`IoVariable.cs`).
///
/// Preserves exact C# discriminants including all `nxnative:` additions at the tail.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u32)]
pub enum IoVariable {
    #[default]
    Invalid = 0,

    BackColorDiffuse,
    BackColorSpecular,
    BaseInstance,
    BaseVertex,
    ClipDistance,
    CtaId,
    DrawIndex,
    FogCoord,
    FragmentCoord,
    FragmentOutputColor,
    FragmentOutputDepth,
    FrontColorDiffuse,
    FrontColorSpecular,
    FrontFacing,
    GlobalId,
    InstanceId,
    InstanceIndex,
    InvocationId,
    Layer,
    PatchVertices,
    PointCoord,
    PointSize,
    Position,
    PrimitiveId,
    SampleId,
    SubgroupEqMask,
    SubgroupGeMask,
    SubgroupGtMask,
    SubgroupLaneId,
    SubgroupLeMask,
    SubgroupLtMask,
    TessellationCoord,
    TessellationLevelInner,
    TessellationLevelOuter,
    TextureCoord,
    ThreadId,
    ThreadKill,
    UserDefined,
    VertexId,
    VertexIndex,
    ViewportIndex,
    ViewportMask,
    /// `nxnative:` appended at the end so earlier values keep their discriminants.
    HelperInvocation,
    /// `nxnative:` perspective barycentric coordinates (`a[0x3b4]`).
    BaryCoord,
    /// `nxnative:` screen-linear barycentric coordinates (`a[0x3a8]`).
    BaryCoordNoPersp,
    /// `nxnative:` hull shader circular buffer address low (system reg 21), lowered by `DirectCbeWrites`.
    DirectCbeAddressLow,
    /// `nxnative:` hull shader circular buffer address high (system reg 22), lowered by `DirectCbeWrites`.
    DirectCbeAddressHigh,
    /// `nxnative:` hull shader read of its own output (`ISBERD` with O), lowered by `DirectCbeWrites`.
    IsbeOutput,
    /// `nxnative:` per-vertex attribute read by Ampere `LDTRAM` (`location * 3 + vertex`).
    UserDefinedPerVertex,
    /// `nxnative:` `gl_SampleMaskIn`.
    SampleMaskIn,
}

impl IoVariable {
    /// Convert a raw discriminant stored in an IR constant operand back into an [`IoVariable`].
    pub const fn from_i32(raw: i32) -> Option<Self> {
        match raw {
            0 => Some(Self::Invalid),
            1 => Some(Self::BackColorDiffuse),
            2 => Some(Self::BackColorSpecular),
            3 => Some(Self::BaseInstance),
            4 => Some(Self::BaseVertex),
            5 => Some(Self::ClipDistance),
            6 => Some(Self::CtaId),
            7 => Some(Self::DrawIndex),
            8 => Some(Self::FogCoord),
            9 => Some(Self::FragmentCoord),
            10 => Some(Self::FragmentOutputColor),
            11 => Some(Self::FragmentOutputDepth),
            12 => Some(Self::FrontColorDiffuse),
            13 => Some(Self::FrontColorSpecular),
            14 => Some(Self::FrontFacing),
            15 => Some(Self::GlobalId),
            16 => Some(Self::InstanceId),
            17 => Some(Self::InstanceIndex),
            18 => Some(Self::InvocationId),
            19 => Some(Self::Layer),
            20 => Some(Self::PatchVertices),
            21 => Some(Self::PointCoord),
            22 => Some(Self::PointSize),
            23 => Some(Self::Position),
            24 => Some(Self::PrimitiveId),
            25 => Some(Self::SampleId),
            26 => Some(Self::SubgroupEqMask),
            27 => Some(Self::SubgroupGeMask),
            28 => Some(Self::SubgroupGtMask),
            29 => Some(Self::SubgroupLaneId),
            30 => Some(Self::SubgroupLeMask),
            31 => Some(Self::SubgroupLtMask),
            32 => Some(Self::TessellationCoord),
            33 => Some(Self::TessellationLevelInner),
            34 => Some(Self::TessellationLevelOuter),
            35 => Some(Self::TextureCoord),
            36 => Some(Self::ThreadId),
            37 => Some(Self::ThreadKill),
            38 => Some(Self::UserDefined),
            39 => Some(Self::VertexId),
            40 => Some(Self::VertexIndex),
            41 => Some(Self::ViewportIndex),
            42 => Some(Self::ViewportMask),
            43 => Some(Self::HelperInvocation),
            44 => Some(Self::BaryCoord),
            45 => Some(Self::BaryCoordNoPersp),
            46 => Some(Self::DirectCbeAddressLow),
            47 => Some(Self::DirectCbeAddressHigh),
            48 => Some(Self::IsbeOutput),
            49 => Some(Self::UserDefinedPerVertex),
            50 => Some(Self::SampleMaskIn),
            _ => None,
        }
    }
}

/// Memory storage kind for load/store/atomic IR operations (`StorageKind.cs`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u32)]
pub enum StorageKind {
    #[default]
    None = 0,
    Input,
    InputPerPatch,
    Output,
    OutputPerPatch,
    ConstantBuffer,
    StorageBuffer,
    LocalMemory,
    SharedMemory,
    SharedMemory8,
    SharedMemory16,
    GlobalMemory,
    GlobalMemoryS8,
    GlobalMemoryS16,
    GlobalMemoryU8,
    GlobalMemoryU16,
    /// `nxnative:` raw 64/128-bit vector load at a host GPU address (`GlobalToStorage.TryGenerateRawStorageOp`).
    GlobalMemoryVector,
}

impl StorageKind {
    #[inline]
    pub const fn is_input_or_output(self) -> bool {
        matches!(
            self,
            Self::Input | Self::InputPerPatch | Self::Output | Self::OutputPerPatch
        )
    }

    #[inline]
    pub const fn is_output(self) -> bool {
        matches!(self, Self::Output | Self::OutputPerPatch)
    }

    #[inline]
    pub const fn is_per_patch(self) -> bool {
        matches!(self, Self::InputPerPatch | Self::OutputPerPatch)
    }
}

/// Flags carried on texture and image IR operations (`TextureFlags.cs`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct TextureFlags(pub u32);

impl TextureFlags {
    pub const NONE: Self = Self(0);
    pub const BINDLESS: Self = Self(1 << 0);
    pub const GATHER: Self = Self(1 << 1);
    pub const DERIVATIVES: Self = Self(1 << 2);
    pub const INT_COORDS: Self = Self(1 << 3);
    pub const LOD_BIAS: Self = Self(1 << 4);
    pub const LOD_LEVEL: Self = Self(1 << 5);
    pub const OFFSET: Self = Self(1 << 6);
    pub const OFFSETS: Self = Self(1 << 7);
    pub const COHERENT: Self = Self(1 << 8);

    /// Surface OOB policy bits preserved for Metal image atomics.
    pub const ATOMIC_BOUNDS_MASK: Self = Self(3 << 20);
    pub const ATOMIC_DISCARD_RESULT: Self = Self(1 << 22);
    pub const ATOMIC_METAL: Self = Self(1 << 23);
    pub const ATOMIC_PREDICATE_RESULT: Self = Self(1 << 24);

    pub const ATOMIC_MASK: Self = Self(15 << 16);

    pub const ADD: Self = Self(0 << 16);
    pub const MINIMUM: Self = Self(1 << 16);
    pub const MAXIMUM: Self = Self(2 << 16);
    pub const INCREMENT: Self = Self(3 << 16);
    pub const DECREMENT: Self = Self(4 << 16);
    pub const BITWISE_AND: Self = Self(5 << 16);
    pub const BITWISE_OR: Self = Self(6 << 16);
    pub const BITWISE_XOR: Self = Self(7 << 16);
    pub const SWAP: Self = Self(8 << 16);
    pub const CAS: Self = Self(9 << 16);

    #[inline]
    pub const fn bits(self) -> u32 {
        self.0
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }
}

impl BitOr for TextureFlags {
    type Output = Self;
    #[inline]
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for TextureFlags {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for TextureFlags {
    type Output = Self;
    #[inline]
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for TextureFlags {
    #[inline]
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

impl Not for TextureFlags {
    type Output = Self;
    #[inline]
    fn not(self) -> Self {
        Self(!self.0)
    }
}

/// Operand classification (`OperandType.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum OperandType {
    Argument = 0,
    Constant = 1,
    ConstantBuffer = 2,
    Label = 3,
    LocalVariable = 4,
    Register = 5,
    Undefined = 6,
}

/// SSA/IR value stored densely inside [`crate::arena::IrArena`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operand {
    pub ty: OperandType,
    pub value: i32,
    /// Assigning operation or phi node (`NodeId::NONE` when unassigned).
    pub asg_op: NodeId,
    /// Deterministic insertion-ordered list of nodes referencing this local variable.
    pub use_ops: SmallInlineVec<NodeId, 4>,
}

impl Operand {
    const CBUF_SLOT_BITS: u32 = 5;
    const CBUF_SLOT_LSB: u32 = 32 - Self::CBUF_SLOT_BITS;
    const CBUF_SLOT_MASK: i32 = (1 << Self::CBUF_SLOT_BITS) - 1;

    #[inline]
    pub fn new(ty: OperandType, value: i32) -> Self {
        Self {
            ty,
            value,
            asg_op: NodeId::NONE,
            use_ops: SmallInlineVec::new(),
        }
    }

    #[inline]
    pub const fn pack_cbuf_info(slot: i32, offset: i32) -> i32 {
        slot.wrapping_shl(Self::CBUF_SLOT_LSB) | offset
    }

    #[inline]
    pub const fn pack_reg_info(index: i32, ty: RegisterType) -> i32 {
        (ty as i32).wrapping_shl(24) | index
    }

    #[inline]
    pub const fn cbuf_slot(&self) -> i32 {
        (self.value >> Self::CBUF_SLOT_LSB) & Self::CBUF_SLOT_MASK
    }

    #[inline]
    pub const fn cbuf_offset(&self) -> i32 {
        self.value & !(Self::CBUF_SLOT_MASK.wrapping_shl(Self::CBUF_SLOT_LSB))
    }

    #[inline]
    pub const fn register(&self) -> Option<Register> {
        if !matches!(self.ty, OperandType::Register) {
            return None;
        }
        let Some(ty) = RegisterType::from_i32(self.value >> 24) else {
            return None;
        };
        Some(Register::new(self.value & 0xffffff, ty))
    }

    #[inline]
    pub const fn as_f32(&self) -> f32 {
        f32::from_bits(self.value as u32)
    }

    pub(crate) fn add_use(&mut self, node: NodeId) {
        if !self.use_ops.contains(&node) {
            self.use_ops.push(node);
        }
    }

    pub(crate) fn remove_use(&mut self, node: NodeId) {
        if let Some(pos) = self.use_ops.iter().position(|&n| n == node) {
            self.use_ops.remove(pos);
        }
    }
}

/// Extra fields carried by texture/image operations (`TextureOperation.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextureOpMeta {
    pub ty: SamplerType,
    pub format: TextureFormat,
    pub flags: TextureFlags,
    pub set: i32,
    pub binding: i32,
    pub sampler_set: i32,
    pub sampler_binding: i32,
}

impl TextureOpMeta {
    pub const DEFAULT_CBUF_SLOT: i32 = -1;

    #[inline]
    pub const fn new(
        ty: SamplerType,
        format: TextureFormat,
        flags: TextureFlags,
        set: i32,
        binding: i32,
    ) -> Self {
        Self {
            ty,
            format,
            flags,
            set,
            binding,
            sampler_set: -1,
            sampler_binding: -1,
        }
    }
}

/// Core IR operation node (`Operation.cs`, `TextureOperation.cs`, `CommentNode.cs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationData {
    pub inst: Instruction,
    pub storage_kind: StorageKind,
    pub force_precise: bool,
    /// `nxnative:` word count (`2` or `4`) for split `LDG.64` / `LDG.128` global loads (`0` otherwise).
    pub global_vector_count: i32,
    /// `nxnative:` word index (`0..count`) within a split global vector load.
    pub global_vector_word: i32,
    /// `nxnative:` unique group ID shared by all words of one split `LDG.64`/`LDG.128` access.
    pub global_vector_group: i32,
    pub index: i32,
    pub dests: SmallInlineVec<OperandId, 2>,
    pub sources: SmallInlineVec<OperandId, 4>,
    pub texture: Option<Box<TextureOpMeta>>,
    pub comment: Option<Box<str>>,
}

impl OperationData {
    #[inline]
    pub fn dest(&self) -> OperandId {
        self.dests.first().copied().unwrap_or(OperandId::NONE)
    }

    #[inline]
    pub fn dests_count(&self) -> usize {
        self.dests.len()
    }

    #[inline]
    pub fn sources_count(&self) -> usize {
        self.sources.len()
    }

    #[inline]
    pub fn get_dest(&self, index: usize) -> Option<OperandId> {
        self.dests.get(index).copied()
    }

    #[inline]
    pub fn get_source(&self, index: usize) -> Option<OperandId> {
        self.sources.get(index).copied()
    }

    #[inline]
    pub fn texture_meta(&self) -> Option<&TextureOpMeta> {
        self.texture.as_deref()
    }

    #[inline]
    pub fn texture_meta_mut(&mut self) -> Option<&mut TextureOpMeta> {
        self.texture.as_deref_mut()
    }

    #[inline]
    pub fn comment_str(&self) -> Option<&str> {
        self.comment.as_deref()
    }
}

/// One incoming `(predecessor_block, operand)` pair of a [`PhiNodeData`] (`PhiNode.cs`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PhiSource {
    pub block: BlockId,
    pub operand: OperandId,
}

const PHI_BLOCK_SET_THRESHOLD: usize = 16;

/// SSA phi node (`PhiNode.cs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhiNodeData {
    pub block: BlockId,
    pub dest: OperandId,
    pub sources: SmallInlineVec<PhiSource, 4>,
    // Boxed to keep PhiNodeData compact (8 B vs 24 B); allocated only when len > 16.
    #[allow(clippy::box_collection)]
    pub(crate) blocks_seen: Option<Box<BTreeSet<BlockId>>>,
}

impl PhiNodeData {
    #[inline]
    pub fn dests_count(&self) -> usize {
        usize::from(self.dest.is_some())
    }

    #[inline]
    pub fn sources_count(&self) -> usize {
        self.sources.len()
    }

    #[inline]
    pub fn get_source(&self, index: usize) -> Option<OperandId> {
        self.sources.get(index).map(|s| s.operand)
    }

    #[inline]
    pub fn get_block(&self, index: usize) -> Option<BlockId> {
        self.sources.get(index).map(|s| s.block)
    }

    /// Insert `(pred_block, operand)` if `pred_block` is not yet present, promoting to a
    /// `BTreeSet` lazily only when a phi accumulates more than [`PHI_BLOCK_SET_THRESHOLD`] inputs.
    pub(crate) fn add_source(&mut self, pred_block: BlockId, operand: OperandId) -> bool {
        if let Some(set) = self.blocks_seen.as_mut() {
            if !set.insert(pred_block) {
                return false;
            }
            self.sources.push(PhiSource {
                block: pred_block,
                operand,
            });
            return true;
        }
        if self.sources.iter().any(|s| s.block == pred_block) {
            return false;
        }
        self.sources.push(PhiSource {
            block: pred_block,
            operand,
        });
        if self.sources.len() > PHI_BLOCK_SET_THRESHOLD {
            let mut set = BTreeSet::new();
            for s in &self.sources {
                set.insert(s.block);
            }
            self.blocks_seen = Some(Box::new(set));
        }
        true
    }
}

/// Discriminated IR node payload (`INode`: `Operation` or `PhiNode`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IrNodeKind {
    Operation(OperationData),
    Phi(PhiNodeData),
}

/// Intrusive doubly-linked list slot stored densely inside [`crate::arena::IrArena`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrNodeSlot {
    pub prev: NodeId,
    pub next: NodeId,
    pub block: BlockId,
    pub alive: bool,
    pub kind: IrNodeKind,
}
