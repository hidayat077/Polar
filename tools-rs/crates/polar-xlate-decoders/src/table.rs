// SPDX-License-Identifier: MIT
//! Maxwell (64-bit) and Ampere SM86 (128-bit) instruction opcode tables and views.
//!
//! Ported from:
//! - `Ryujinx.Graphics.Shader/Decoders/InstName.cs`
//! - `Ryujinx.Graphics.Shader/Decoders/InstProps.cs`
//! - `Ryujinx.Graphics.Shader/Decoders/InstOp.cs`
//! - `Ryujinx.Graphics.Shader/Decoders/AmpereOp.cs`
//! - `Ryujinx.Graphics.Shader/Decoders/InstTable.cs`
//! - MIT opcode metadata from `Ryujinx.Graphics.Shader/Instructions/InstEmitAmpere{,Alu,Mem,Tensor}.cs`
//!   (excluding GPL-3.0-or-later `InstEmitAmpereMesh.cs`, which lives solely in `polar-xlate-mesh-gpl`).

use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign};
use std::sync::OnceLock;

use polar_xlate_ir::register_consts;

use crate::reg::{Ccc, InstConditional};

/// Decoded guest instruction mnemonic (`InstName.cs`).
#[allow(non_camel_case_types)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(u8)]
pub enum InstName {
    #[default]
    Invalid = 0,
    Al2p,
    Ald,
    Ast,
    Atom,
    AtomCas,
    Atoms,
    AtomsCas,
    B2r,
    Bar,
    Bfe,
    Bfi,
    Bpt,
    Bra,
    Brk,
    Brx,
    Cal,
    Cctl,
    Cctll,
    Cctlt,
    Cont,
    Cset,
    Csetp,
    Cs2r,
    Dadd,
    Depbar,
    Dfma,
    Dmnmx,
    Dmul,
    Dset,
    Dsetp,
    Exit,
    F2f,
    F2i,
    Fadd,
    Fadd32i,
    Fchk,
    Fcmp,
    Ffma,
    Ffma32i,
    Flo,
    Fmnmx,
    Fmul,
    Fmul32i,
    Fset,
    Fsetp,
    Fswzadd,
    Getcrsptr,
    Getlmembase,
    Hadd2,
    Hadd232i,
    Hfma2,
    Hmul2,
    Hmul232i,
    Hset2,
    Hsetp2,
    I2f,
    I2i,
    Iadd,
    Iadd32i,
    Iadd3,
    Icmp,
    Ide,
    Idp,
    Imad,
    Imad32i,
    Imadsp,
    Imnmx,
    Imul,
    Imul32i,
    Ipa,
    Isberd,
    Iscadd,
    Iscadd32i,
    Iset,
    Isetp,
    Jcal,
    Jmp,
    Jmx,
    Kil,
    Ld,
    Ldc,
    Ldg,
    Ldl,
    Lds,
    Lea,
    LeaHi,
    Lepc,
    Longjmp,
    Lop,
    Lop3,
    Lop32i,
    Membar,
    Mov,
    Mov32i,
    Mufu,
    Nop,
    Out,
    P2r,
    Pbk,
    Pcnt,
    Pexit,
    Pixld,
    Plongjmp,
    Popc,
    Pret,
    Prmt,
    Pset,
    Psetp,
    R2b,
    R2p,
    Ram,
    Red,
    Ret,
    Rro,
    Rtt,
    S2r,
    Sam,
    Sel,
    Setcrsptr,
    Setlmembase,
    Shf,
    Shf_2,
    Shf_3,
    Shf_4,
    Shfl,
    Shl,
    Shr,
    Ssy,
    St,
    Stg,
    Stl,
    Stp,
    Sts,
    SuatomB,
    Suatom,
    SuatomB2,
    SuatomCasB,
    SuatomCas,
    SuldDB,
    SuldD,
    SuldB,
    Suld,
    SuredB,
    Sured,
    SustDB,
    SustD,
    SustB,
    Sust,
    Sync,
    Tex,
    TexB,
    Texs,
    TexsF16,
    Tld,
    TldB,
    Tlds,
    TldsF16,
    Tld4,
    Tld4B,
    Tld4s,
    Tld4sF16,
    Tmml,
    TmmlB,
    Txa,
    Txd,
    TxdB,
    Txq,
    TxqB,
    Vabsdiff,
    Vabsdiff4,
    Vadd,
    Vmad,
    Vmnmx,
    Vote,
    Votevtg,
    Vset,
    Vsetp,
    Vshl,
    Vshr,
    Xmad,
}

/// Instruction operand and control-flow property flags (`InstProps.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct InstProps(u16);

impl InstProps {
    pub const NONE: Self = Self(0);
    pub const RD: Self = Self(1 << 0);
    pub const RD2: Self = Self(1 << 1);
    pub const RA: Self = Self(1 << 2);
    pub const RB: Self = Self(1 << 3);
    pub const RB2: Self = Self(1 << 4);
    pub const IB: Self = Self(1 << 5);
    pub const RC: Self = Self(1 << 6);

    pub const PD: Self = Self(1 << 7);
    pub const LPD: Self = Self(2 << 7);
    pub const SPD: Self = Self(3 << 7);
    pub const TPD: Self = Self(4 << 7);
    pub const VPD: Self = Self(5 << 7);
    pub const PD_MASK: Self = Self(7 << 7);

    pub const PDN: Self = Self(1 << 10);
    pub const PS: Self = Self(1 << 11);
    pub const TEX: Self = Self(1 << 12);
    pub const TEX_B: Self = Self(1 << 13);
    pub const BRA: Self = Self(1 << 14);
    pub const NO_PRED: Self = Self(1 << 15);

    #[inline]
    pub const fn from_bits(bits: u16) -> Self {
        Self(bits)
    }

    #[inline]
    pub const fn bits(self) -> u16 {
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

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl BitOr for InstProps {
    type Output = Self;
    #[inline]
    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for InstProps {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for InstProps {
    type Output = Self;
    #[inline]
    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for InstProps {
    #[inline]
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

/// Acyclic dispatch identifier for Maxwell emitters (`InstEmit.*` in `InstTable.cs`).
#[allow(non_camel_case_types)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(u16)]
pub enum MaxwellEmitter {
    #[default]
    Invalid = 0,
    Al2p,
    Ald,
    Ast,
    Atom,
    AtomCas,
    Atoms,
    AtomsCas,
    B2r,
    Bar,
    BfeC,
    BfeI,
    BfeR,
    BfiC,
    BfiI,
    BfiR,
    BfiRc,
    Bpt,
    Bra,
    Brk,
    Brx,
    Cal,
    Cctl,
    Cctll,
    Cctlt,
    Cont,
    Cs2r,
    Cset,
    Csetp,
    DaddC,
    DaddI,
    DaddR,
    Depbar,
    DfmaC,
    DfmaI,
    DfmaR,
    DfmaRc,
    DmnmxC,
    DmnmxI,
    DmnmxR,
    DmulC,
    DmulI,
    DmulR,
    DsetC,
    DsetI,
    DsetR,
    DsetpC,
    DsetpI,
    DsetpR,
    Exit,
    F2fC,
    F2fI,
    F2fR,
    F2iC,
    F2iI,
    F2iR,
    Fadd32i,
    FaddC,
    FaddI,
    FaddR,
    FchkC,
    FchkI,
    FchkR,
    FcmpC,
    FcmpI,
    FcmpR,
    FcmpRc,
    Ffma32i,
    FfmaC,
    FfmaI,
    FfmaR,
    FfmaRc,
    FloC,
    FloI,
    FloR,
    FmnmxC,
    FmnmxI,
    FmnmxR,
    Fmul32i,
    FmulC,
    FmulI,
    FmulR,
    FsetC,
    FsetI,
    FsetR,
    FsetpC,
    FsetpI,
    FsetpR,
    Fswzadd,
    Getcrsptr,
    Getlmembase,
    Hadd232i,
    Hadd2C,
    Hadd2I,
    Hadd2R,
    Hfma232i,
    Hfma2C,
    Hfma2I,
    Hfma2R,
    Hfma2Rc,
    Hmul232i,
    Hmul2C,
    Hmul2I,
    Hmul2R,
    Hset2C,
    Hset2I,
    Hset2R,
    Hsetp2C,
    Hsetp2I,
    Hsetp2R,
    I2fC,
    I2fI,
    I2fR,
    I2iC,
    I2iI,
    I2iR,
    Iadd32i,
    Iadd3C,
    Iadd3I,
    Iadd3R,
    IaddC,
    IaddI,
    IaddR,
    IcmpC,
    IcmpI,
    IcmpR,
    IcmpRc,
    Ide,
    IdpC,
    IdpR,
    Imad32i,
    ImadC,
    ImadI,
    ImadR,
    ImadRc,
    ImadspC,
    ImadspI,
    ImadspR,
    ImadspRc,
    ImnmxC,
    ImnmxI,
    ImnmxR,
    Imul32i,
    ImulC,
    ImulI,
    ImulR,
    Ipa,
    Isberd,
    Iscadd32i,
    IscaddC,
    IscaddI,
    IscaddR,
    IsetC,
    IsetI,
    IsetR,
    IsetpC,
    IsetpI,
    IsetpR,
    Jcal,
    Jmp,
    Jmx,
    Kil,
    Ld,
    Ldc,
    Ldg,
    Ldl,
    Lds,
    LeaC,
    LeaHiC,
    LeaHiR,
    LeaI,
    LeaR,
    Lepc,
    Longjmp,
    Lop32i,
    Lop3C,
    Lop3I,
    Lop3R,
    LopC,
    LopI,
    LopR,
    Membar,
    Mov32i,
    MovC,
    MovI,
    MovR,
    Mufu,
    Nop,
    OutC,
    OutI,
    OutR,
    P2rC,
    P2rI,
    P2rR,
    Pbk,
    Pcnt,
    Pexit,
    Pixld,
    Plongjmp,
    PopcC,
    PopcI,
    PopcR,
    Pret,
    PrmtC,
    PrmtI,
    PrmtR,
    PrmtRc,
    Pset,
    Psetp,
    R2b,
    R2pC,
    R2pI,
    R2pR,
    Ram,
    Red,
    Ret,
    RroC,
    RroI,
    RroR,
    Rtt,
    S2r,
    Sam,
    SelC,
    SelI,
    SelR,
    Setcrsptr,
    Setlmembase,
    ShfLI,
    ShfLR,
    ShfRI,
    ShfRR,
    Shfl,
    ShlC,
    ShlI,
    ShlR,
    ShrC,
    ShrI,
    ShrR,
    Ssy,
    St,
    Stg,
    Stl,
    Stp,
    Sts,
    Suatom,
    SuatomB,
    SuatomB2,
    SuatomCas,
    SuatomCasB,
    Suld,
    SuldB,
    SuldD,
    SuldDB,
    Sured,
    SuredB,
    Sust,
    SustB,
    SustD,
    SustDB,
    Sync,
    Tex,
    TexB,
    Texs,
    TexsF16,
    Tld,
    Tld4,
    Tld4B,
    Tld4s,
    Tld4sF16,
    TldB,
    Tlds,
    TldsF16,
    Tmml,
    TmmlB,
    Txa,
    Txd,
    TxdB,
    Txq,
    TxqB,
    Vabsdiff,
    Vabsdiff4,
    Vadd,
    Vmad,
    Vmnmx,
    Vote,
    Votevtg,
    Vset,
    Vsetp,
    Vshl,
    Vshr,
    XmadC,
    XmadI,
    XmadR,
    XmadRc,
}

/// Acyclic dispatch identifier for MIT Ampere SM86 emitters (`InstEmitAmpere*.cs`).
///
/// GPL-3.0-or-later task/mesh emitters (`0x923`/`0x927`) are dispatched by `polar-xlate-mesh-gpl`
/// when the `ampere-mesh-gpl` feature is enabled.
#[allow(non_camel_case_types)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(u16)]
pub enum AmpereEmitter {
    #[default]
    Unsupported = 0,
    AAl2p,
    AAld,
    AAst,
    AAtomg,
    AAtomgCas,
    AAtoms,
    AAtomsCas,
    ABar,
    ABmsk,
    ABra,
    ABrev,
    ABrx,
    ACall,
    ACs2r,
    ADadd,
    ADfma,
    ADmul,
    ADsetp,
    AErrbar,
    AExit,
    AF2f,
    AF2fp,
    AF2i,
    AF2i64,
    AF2ip,
    AFadd,
    AFfma,
    AFlo,
    AFmnmx,
    AFmul,
    AFrnd,
    AFsel,
    AFset,
    AFsetp,
    AFswzadd,
    AGuardCull,
    AHadd2,
    AHfma2,
    AHmma,
    AHmnmx2,
    AHmul2,
    AHset2,
    AHsetp2,
    AI2f,
    AI2f64,
    AI2fp,
    AI2i,
    AIabs,
    AIadd3,
    AImad,
    AImadHi,
    AImadWide,
    AImma,
    AImnmx,
    AIpa,
    AIsberd,
    AIsetp,
    AKill,
    ALdLocalShared,
    ALdTram,
    ALdc,
    ALdcBindless,
    ALdg,
    ALdsm,
    ALea,
    ALepc,
    ALop3,
    AMatch,
    AMembar,
    AMov,
    AMovm,
    AMufu,
    ANop,
    AOut,
    AP2r,
    APixelCovered,
    APlop3,
    APlop3Sign,
    APopc,
    APrmt,
    AR2p,
    AR2ur,
    ARed,
    ARedux,
    ARet,
    AS2r,
    ASel,
    ASgxt,
    AShf,
    AShfl,
    AStLocalShared,
    AStg,
    ASuatom,
    ASuatomCas,
    ASured,
    ASurface,
    ATex,
    ATxq,
    AUMov,
    AUldc,
    AUp2ur,
    AVote,
}

/// Unified emitter dispatch key attached to a decoded [`InstOp`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum EmitterKind {
    #[default]
    Invalid,
    Maxwell(MaxwellEmitter),
    Ampere(AmpereEmitter),
}

/// Decoded guest instruction (`InstOp.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InstOp {
    pub address: u64,
    pub raw_opcode: u64,
    /// Ampere bits 64..127 (0 on Maxwell).
    pub raw_opcode_hi: u64,
    pub is_ampere: bool,
    pub name: InstName,
    pub emitter: EmitterKind,
    pub props: InstProps,
}

impl InstOp {
    #[inline]
    pub const fn new_maxwell(
        address: u64,
        raw_opcode: u64,
        name: InstName,
        emitter: MaxwellEmitter,
        props: InstProps,
    ) -> Self {
        Self {
            address,
            raw_opcode,
            raw_opcode_hi: 0,
            is_ampere: false,
            name,
            emitter: match emitter {
                MaxwellEmitter::Invalid => EmitterKind::Invalid,
                e => EmitterKind::Maxwell(e),
            },
            props,
        }
    }

    #[inline]
    pub const fn new_ampere(
        address: u64,
        raw_opcode: u64,
        raw_opcode_hi: u64,
        name: InstName,
        emitter: AmpereEmitter,
        props: InstProps,
    ) -> Self {
        Self {
            address,
            raw_opcode,
            raw_opcode_hi,
            is_ampere: true,
            name,
            emitter: EmitterKind::Ampere(emitter),
            props,
        }
    }

    /// Compute the Maxwell relative-branch target address (`InstOp.GetAbsoluteAddress`).
    #[inline]
    pub const fn get_absolute_address(self) -> u64 {
        let rel = (((self.raw_opcode >> 20) as i32).wrapping_shl(8)) >> 8;
        (self.address as i64)
            .wrapping_add(rel as i64)
            .wrapping_add(8) as u64
    }

    /// Return `true` when execution never continues at the next instruction
    /// (`Decoder.IsUnconditionalBranch` in `Decoder.cs`).
    ///
    /// Preserves the Polar/switch2mac Mario Kart World fix: Maxwell `CAL` carries
    /// `InstProps::BRA` to end its block, but always returns to the next instruction
    /// and therefore keeps its fall-through edge.
    #[inline]
    pub const fn is_unconditional_branch(self) -> bool {
        if self.is_ampere {
            return self.props.contains(InstProps::BRA)
                && is_unconditional_ampere(AmpereOp::from_inst_op(self));
        }

        !matches!(self.name, InstName::Cal)
            && is_unconditional_maxwell(self)
            && self.props.contains(InstProps::BRA)
    }
}

#[inline]
const fn is_unconditional_maxwell(op: InstOp) -> bool {
    let cond = InstConditional(op.raw_opcode);
    if matches!(op.name, InstName::Bra | InstName::Exit) && !matches!(cond.ccc(), Ccc::T) {
        return false;
    }
    cond.pred() == register_consts::PREDICATE_TRUE_INDEX && !cond.pred_inv()
}

/// Whether an Ampere control-flow instruction never falls through to the next instruction.
#[inline]
pub(crate) const fn is_unconditional_ampere(op: AmpereOp) -> bool {
    if op.opcode() == ampere_opcodes::CALL {
        return false;
    }
    if op.pred() != register_consts::PREDICATE_TRUE_INDEX || op.pred_inv() {
        return false;
    }
    if matches!(
        op.opcode(),
        ampere_opcodes::BRA | ampere_opcodes::EXIT | ampere_opcodes::KILL
    ) {
        return op.bits(87, 90) == register_consts::PREDICATE_TRUE_INDEX && !op.bit(90);
    }
    true
}

/// One 128-bit Ampere (SM86, NVN2) instruction view (`AmpereOp.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AmpereOp {
    pub lo: u64,
    pub hi: u64,
}

impl AmpereOp {
    #[inline]
    pub const fn new(lo: u64, hi: u64) -> Self {
        Self { lo, hi }
    }

    #[inline]
    pub const fn from_inst_op(op: InstOp) -> Self {
        Self {
            lo: op.raw_opcode,
            hi: op.raw_opcode_hi,
        }
    }

    /// Extract bits `[lo, hi)` as an unsigned 64-bit value (`hi - lo <= 64`).
    #[inline]
    pub const fn field(self, lo: u32, hi: u32) -> u64 {
        let v: u128 = ((self.hi as u128) << 64) | (self.lo as u128);
        let n = hi - lo;
        let mask: u128 = if n >= 64 {
            u64::MAX as u128
        } else {
            (1u128 << n) - 1
        };
        ((v >> lo) & mask) as u64
    }

    #[inline]
    pub const fn bits(self, lo: u32, hi: u32) -> i32 {
        self.field(lo, hi) as i32
    }

    #[inline]
    pub const fn bit(self, n: u32) -> bool {
        self.field(n, n + 1) != 0
    }

    #[inline]
    pub const fn signed_field(self, lo: u32, hi: u32) -> i64 {
        let n = hi - lo;
        let shift = 64 - n;
        ((self.field(lo, hi).wrapping_shl(shift)) as i64) >> shift
    }

    #[inline]
    pub const fn opcode(self) -> i32 {
        (self.lo & 0xfff) as i32
    }

    /// ALU operand form: 1 R-R, 2 R-imm (C slot), 3 R-cbuf (C slot), 4 imm, 5 cbuf, 6 UR, 7 UR (C slot).
    #[inline]
    pub const fn form(self) -> i32 {
        self.bits(9, 12)
    }

    #[inline]
    pub const fn pred(self) -> i32 {
        self.bits(12, 15)
    }

    #[inline]
    pub const fn pred_inv(self) -> bool {
        self.bit(15)
    }

    #[inline]
    pub const fn rd(self) -> i32 {
        self.bits(16, 24)
    }

    #[inline]
    pub const fn ra(self) -> i32 {
        self.bits(24, 32)
    }

    #[inline]
    pub const fn rb(self) -> i32 {
        self.bits(32, 40)
    }

    #[inline]
    pub const fn rc(self) -> i32 {
        self.bits(64, 72)
    }

    #[inline]
    pub const fn imm32(self) -> u32 {
        (self.lo >> 32) as u32
    }

    /// Signed branch byte offset (bits 34..82 as a signed word offset, multiplied by 4).
    #[inline]
    pub const fn branch_offset(self) -> i64 {
        self.signed_field(34, 82).wrapping_mul(4)
    }
}

/// Named Ampere 12-bit opcodes used by the decoder (`AmpereOpcodes` in `InstEmitAmpere.cs`).
pub mod ampere_opcodes {
    pub const BRA: i32 = 0x947;
    pub const BRX: i32 = 0x949;
    /// BRX on a uniform register.
    pub const BRXU: i32 = 0x958;
    pub const EXIT: i32 = 0x94d;
    pub const KILL: i32 = 0x95b;
    pub const RET: i32 = 0x950;
    pub const CALL: i32 = 0x944;
    pub const IPA: i32 = 0x326;
    pub const IPA_IDX: i32 = 0x526;
    pub const ALD: i32 = 0x321;
    pub const AST: i32 = 0x322;
    pub const LDC: i32 = 0xb82;
    pub const LDL: i32 = 0x983;
}

const ENCODING_BITS: usize = 14;
const MAXWELL_TABLE_LEN: usize = 1 << ENCODING_BITS;

#[derive(Debug, Clone, Copy, Default)]
struct MaxwellTableEntry {
    name: InstName,
    emitter: MaxwellEmitter,
    props: InstProps,
    x_bits: u8,
}

static MAXWELL_TABLE: OnceLock<Box<[MaxwellTableEntry]>> = OnceLock::new();

fn maxwell_table() -> &'static [MaxwellTableEntry] {
    MAXWELL_TABLE
        .get_or_init(|| {
            let mut table =
                vec![MaxwellTableEntry::default(); MAXWELL_TABLE_LEN].into_boxed_slice();
            populate_maxwell_table(&mut table);
            table
        })
        .as_ref()
}

fn add_maxwell(
    table: &mut [MaxwellTableEntry],
    encoding: &str,
    name: InstName,
    emitter: MaxwellEmitter,
    props: InstProps,
) {
    let bytes = encoding.as_bytes();
    let mut bit: usize = ENCODING_BITS;
    let mut value: usize = 0;
    let mut x_mask: usize = 0;
    let mut x_bits: usize = 0;
    let mut x_pos = [0usize; ENCODING_BITS];

    for &b in bytes.iter().take(ENCODING_BITS) {
        bit -= 1;
        if b == b'1' {
            value |= 1usize << bit;
        } else if b == b'x' {
            x_mask |= 1usize << bit;
            x_pos[x_bits] = bit;
            x_bits += 1;
        }
    }

    let keep_mask = !x_mask;
    let entry = MaxwellTableEntry {
        name,
        emitter,
        props,
        x_bits: x_bits as u8,
    };

    for idx in 0..(1usize << x_bits) {
        let mut slot = value & keep_mask;
        for (x, &pos) in x_pos.iter().enumerate().take(x_bits) {
            slot |= ((idx >> x) & 1) << pos;
        }
        let cur = &mut table[slot];
        if matches!(cur.emitter, MaxwellEmitter::Invalid) || cur.x_bits > entry.x_bits {
            *cur = entry;
        }
    }
}

/// Maxwell 64-bit instruction lookup table (`InstTable.cs`).
pub struct InstTable;

impl InstTable {
    /// Decode one Maxwell 64-bit instruction word into an [`InstOp`].
    #[inline]
    pub fn get_op(address: u64, opcode: u64) -> InstOp {
        let slot = (opcode >> (64 - ENCODING_BITS)) as usize;
        let entry = maxwell_table()[slot];
        if !matches!(entry.emitter, MaxwellEmitter::Invalid) {
            InstOp::new_maxwell(address, opcode, entry.name, entry.emitter, entry.props)
        } else {
            InstOp::new_maxwell(
                address,
                opcode,
                InstName::Invalid,
                MaxwellEmitter::Invalid,
                InstProps::NONE,
            )
        }
    }
}

fn populate_maxwell_table(table: &mut [MaxwellTableEntry]) {
    let a = add_maxwell;
    a(
        table,
        "1110111110100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Al2p,
        MaxwellEmitter::Al2p,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "1110111111011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Ald,
        MaxwellEmitter::Ald,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "1110111111110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Ast,
        MaxwellEmitter::Ast,
        InstProps::RA | InstProps::RB2 | InstProps::RC,
    );
    a(
        table,
        "11101101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Atom,
        MaxwellEmitter::Atom,
        InstProps::RD | InstProps::RA | InstProps::RB,
    );
    a(
        table,
        "111011101111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::AtomCas,
        MaxwellEmitter::AtomCas,
        InstProps::RD | InstProps::RA | InstProps::RB,
    );
    a(
        table,
        "11101100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Atoms,
        MaxwellEmitter::Atoms,
        InstProps::RD | InstProps::RA | InstProps::RB,
    );
    a(
        table,
        "111011100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::AtomsCas,
        MaxwellEmitter::AtomsCas,
        InstProps::RD | InstProps::RA | InstProps::RB,
    );
    a(
        table,
        "1111000010111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::B2r,
        MaxwellEmitter::B2r,
        InstProps::RD | InstProps::RA | InstProps::VPD,
    );
    a(
        table,
        "1111000010101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Bar,
        MaxwellEmitter::Bar,
        InstProps::RA | InstProps::PS,
    );
    a(
        table,
        "0101110000000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Bfe,
        MaxwellEmitter::BfeR,
        InstProps::RD | InstProps::RA | InstProps::RB,
    );
    a(
        table,
        "0011100x00000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Bfe,
        MaxwellEmitter::BfeI,
        InstProps::RD | InstProps::RA | InstProps::IB,
    );
    a(
        table,
        "0100110000000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Bfe,
        MaxwellEmitter::BfeC,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "0101101111110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Bfi,
        MaxwellEmitter::BfiR,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "0011011x11110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Bfi,
        MaxwellEmitter::BfiI,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::RC,
    );
    a(
        table,
        "0100101111110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Bfi,
        MaxwellEmitter::BfiC,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "0101001111110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Bfi,
        MaxwellEmitter::BfiRc,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "111000111010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Bpt,
        MaxwellEmitter::Bpt,
        InstProps::NO_PRED,
    );
    a(
        table,
        "111000100100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Bra,
        MaxwellEmitter::Bra,
        InstProps::BRA,
    );
    a(
        table,
        "111000110100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Brk,
        MaxwellEmitter::Brk,
        InstProps::BRA,
    );
    a(
        table,
        "111000100101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Brx,
        MaxwellEmitter::Brx,
        InstProps::RA | InstProps::BRA,
    );
    a(
        table,
        "111000100110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Cal,
        MaxwellEmitter::Cal,
        InstProps::BRA | InstProps::NO_PRED,
    );
    a(
        table,
        "11101111011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Cctl,
        MaxwellEmitter::Cctl,
        InstProps::RA,
    );
    a(
        table,
        "1110111110000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Cctll,
        MaxwellEmitter::Cctll,
        InstProps::RA,
    );
    a(
        table,
        "1110101111110xx0000000000000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Cctlt,
        MaxwellEmitter::Cctlt,
        InstProps::NONE,
    );
    a(
        table,
        "1110101111101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Cctlt,
        MaxwellEmitter::Cctlt,
        InstProps::RC,
    );
    a(
        table,
        "111000110101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Cont,
        MaxwellEmitter::Cont,
        InstProps::BRA,
    );
    a(
        table,
        "0101000010011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Cset,
        MaxwellEmitter::Cset,
        InstProps::RD | InstProps::PS,
    );
    a(
        table,
        "0101000010100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Csetp,
        MaxwellEmitter::Csetp,
        InstProps::PD | InstProps::PDN | InstProps::PS,
    );
    a(
        table,
        "0101000011001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Cs2r,
        MaxwellEmitter::Cs2r,
        InstProps::RD,
    );
    a(
        table,
        "0101110001110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Dadd,
        MaxwellEmitter::DaddR,
        InstProps::RD | InstProps::RA | InstProps::RB,
    );
    a(
        table,
        "0011100x01110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Dadd,
        MaxwellEmitter::DaddI,
        InstProps::RD | InstProps::RA | InstProps::IB,
    );
    a(
        table,
        "0100110001110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Dadd,
        MaxwellEmitter::DaddC,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "1111000011110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Depbar,
        MaxwellEmitter::Depbar,
        InstProps::NONE,
    );
    a(
        table,
        "010110110111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Dfma,
        MaxwellEmitter::DfmaR,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "0011011x0111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Dfma,
        MaxwellEmitter::DfmaI,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::RC,
    );
    a(
        table,
        "010010110111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Dfma,
        MaxwellEmitter::DfmaC,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "010100110111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Dfma,
        MaxwellEmitter::DfmaRc,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "0101110001010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Dmnmx,
        MaxwellEmitter::DmnmxR,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::PS,
    );
    a(
        table,
        "0011100x01010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Dmnmx,
        MaxwellEmitter::DmnmxI,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::PS,
    );
    a(
        table,
        "0100110001010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Dmnmx,
        MaxwellEmitter::DmnmxC,
        InstProps::RD | InstProps::RA | InstProps::PS,
    );
    a(
        table,
        "0101110010000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Dmul,
        MaxwellEmitter::DmulR,
        InstProps::RD | InstProps::RA | InstProps::RB,
    );
    a(
        table,
        "0011100x10000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Dmul,
        MaxwellEmitter::DmulI,
        InstProps::RD | InstProps::RA | InstProps::IB,
    );
    a(
        table,
        "0100110010000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Dmul,
        MaxwellEmitter::DmulC,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "010110010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Dset,
        MaxwellEmitter::DsetR,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::PS,
    );
    a(
        table,
        "0011001x0xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Dset,
        MaxwellEmitter::DsetI,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::PS,
    );
    a(
        table,
        "010010010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Dset,
        MaxwellEmitter::DsetC,
        InstProps::RD | InstProps::RA | InstProps::PS,
    );
    a(
        table,
        "010110111000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Dsetp,
        MaxwellEmitter::DsetpR,
        InstProps::RA | InstProps::RB | InstProps::PD | InstProps::PDN | InstProps::PS,
    );
    a(
        table,
        "0011011x1000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Dsetp,
        MaxwellEmitter::DsetpI,
        InstProps::RA | InstProps::IB | InstProps::PD | InstProps::PDN | InstProps::PS,
    );
    a(
        table,
        "010010111000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Dsetp,
        MaxwellEmitter::DsetpC,
        InstProps::RA | InstProps::PD | InstProps::PDN | InstProps::PS,
    );
    a(
        table,
        "111000110000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Exit,
        MaxwellEmitter::Exit,
        InstProps::BRA,
    );
    a(
        table,
        "0101110010101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::F2f,
        MaxwellEmitter::F2fR,
        InstProps::RD | InstProps::RB,
    );
    a(
        table,
        "0011100x10101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::F2f,
        MaxwellEmitter::F2fI,
        InstProps::RD | InstProps::IB,
    );
    a(
        table,
        "0100110010101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::F2f,
        MaxwellEmitter::F2fC,
        InstProps::RD,
    );
    a(
        table,
        "0101110010110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::F2i,
        MaxwellEmitter::F2iR,
        InstProps::RD | InstProps::RB,
    );
    a(
        table,
        "0011100x10110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::F2i,
        MaxwellEmitter::F2iI,
        InstProps::RD | InstProps::IB,
    );
    a(
        table,
        "0100110010110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::F2i,
        MaxwellEmitter::F2iC,
        InstProps::RD,
    );
    a(
        table,
        "0101110001011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fadd,
        MaxwellEmitter::FaddR,
        InstProps::RD | InstProps::RA | InstProps::RB,
    );
    a(
        table,
        "0011100x01011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fadd,
        MaxwellEmitter::FaddI,
        InstProps::RD | InstProps::RA | InstProps::IB,
    );
    a(
        table,
        "0100110001011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fadd,
        MaxwellEmitter::FaddC,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "000010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fadd32i,
        MaxwellEmitter::Fadd32i,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "0101110010001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fchk,
        MaxwellEmitter::FchkR,
        InstProps::RA | InstProps::RB | InstProps::PD,
    );
    a(
        table,
        "0011100x10001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fchk,
        MaxwellEmitter::FchkI,
        InstProps::RA | InstProps::IB | InstProps::PD,
    );
    a(
        table,
        "0100110010001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fchk,
        MaxwellEmitter::FchkC,
        InstProps::RA | InstProps::PD,
    );
    a(
        table,
        "010110111010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fcmp,
        MaxwellEmitter::FcmpR,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "0011011x1010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fcmp,
        MaxwellEmitter::FcmpI,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::RC,
    );
    a(
        table,
        "010010111010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fcmp,
        MaxwellEmitter::FcmpC,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "010100111010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fcmp,
        MaxwellEmitter::FcmpRc,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "010110011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Ffma,
        MaxwellEmitter::FfmaR,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "0011001x1xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Ffma,
        MaxwellEmitter::FfmaI,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::RC,
    );
    a(
        table,
        "010010011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Ffma,
        MaxwellEmitter::FfmaC,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "010100011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Ffma,
        MaxwellEmitter::FfmaRc,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "000011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Ffma32i,
        MaxwellEmitter::Ffma32i,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "0101110000110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Flo,
        MaxwellEmitter::FloR,
        InstProps::RD | InstProps::RB,
    );
    a(
        table,
        "0011100x00110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Flo,
        MaxwellEmitter::FloI,
        InstProps::RD | InstProps::IB,
    );
    a(
        table,
        "0100110000110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Flo,
        MaxwellEmitter::FloC,
        InstProps::RD,
    );
    a(
        table,
        "0101110001100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fmnmx,
        MaxwellEmitter::FmnmxR,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::PS,
    );
    a(
        table,
        "0011100x01100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fmnmx,
        MaxwellEmitter::FmnmxI,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::PS,
    );
    a(
        table,
        "0100110001100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fmnmx,
        MaxwellEmitter::FmnmxC,
        InstProps::RD | InstProps::RA | InstProps::PS,
    );
    a(
        table,
        "0101110001101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fmul,
        MaxwellEmitter::FmulR,
        InstProps::RD | InstProps::RA | InstProps::RB,
    );
    a(
        table,
        "0011100x01101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fmul,
        MaxwellEmitter::FmulI,
        InstProps::RD | InstProps::RA | InstProps::IB,
    );
    a(
        table,
        "0100110001101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fmul,
        MaxwellEmitter::FmulC,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "00011110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fmul32i,
        MaxwellEmitter::Fmul32i,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "01011000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fset,
        MaxwellEmitter::FsetR,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::PS,
    );
    a(
        table,
        "0011000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fset,
        MaxwellEmitter::FsetI,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::PS,
    );
    a(
        table,
        "01001000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fset,
        MaxwellEmitter::FsetC,
        InstProps::RD | InstProps::RA | InstProps::PS,
    );
    a(
        table,
        "010110111011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fsetp,
        MaxwellEmitter::FsetpR,
        InstProps::RA | InstProps::RB | InstProps::PD | InstProps::PDN | InstProps::PS,
    );
    a(
        table,
        "0011011x1011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fsetp,
        MaxwellEmitter::FsetpI,
        InstProps::RA | InstProps::IB | InstProps::PD | InstProps::PDN | InstProps::PS,
    );
    a(
        table,
        "010010111011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fsetp,
        MaxwellEmitter::FsetpC,
        InstProps::RA | InstProps::PD | InstProps::PDN | InstProps::PS,
    );
    a(
        table,
        "0101000011111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Fswzadd,
        MaxwellEmitter::Fswzadd,
        InstProps::RD | InstProps::RA | InstProps::RB,
    );
    a(
        table,
        "111000101100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Getcrsptr,
        MaxwellEmitter::Getcrsptr,
        InstProps::RD | InstProps::NO_PRED,
    );
    a(
        table,
        "111000101101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Getlmembase,
        MaxwellEmitter::Getlmembase,
        InstProps::RD | InstProps::NO_PRED,
    );
    a(
        table,
        "0101110100010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Hadd2,
        MaxwellEmitter::Hadd2R,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "0111101x0xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Hadd2,
        MaxwellEmitter::Hadd2I,
        InstProps::RD | InstProps::RA | InstProps::IB,
    );
    a(
        table,
        "0111101x1xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Hadd2,
        MaxwellEmitter::Hadd2C,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "0010110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Hadd232i,
        MaxwellEmitter::Hadd232i,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "0101110100000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Hfma2,
        MaxwellEmitter::Hfma2R,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "01110xxx0xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Hfma2,
        MaxwellEmitter::Hfma2I,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::RC,
    );
    a(
        table,
        "01110xxx1xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Hfma2,
        MaxwellEmitter::Hfma2C,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "01100xxx1xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Hfma2,
        MaxwellEmitter::Hfma2Rc,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "0010100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Hfma2,
        MaxwellEmitter::Hfma232i,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "0101110100001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Hmul2,
        MaxwellEmitter::Hmul2R,
        InstProps::RD | InstProps::RA | InstProps::RB,
    );
    a(
        table,
        "0111100x0xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Hmul2,
        MaxwellEmitter::Hmul2I,
        InstProps::RD | InstProps::RA | InstProps::IB,
    );
    a(
        table,
        "0111100x1xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Hmul2,
        MaxwellEmitter::Hmul2C,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "0010101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Hmul232i,
        MaxwellEmitter::Hmul232i,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "0101110100011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Hset2,
        MaxwellEmitter::Hset2R,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::PS,
    );
    a(
        table,
        "0111110x0xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Hset2,
        MaxwellEmitter::Hset2I,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::PS,
    );
    a(
        table,
        "0111110x1xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Hset2,
        MaxwellEmitter::Hset2C,
        InstProps::RD | InstProps::RA | InstProps::PS,
    );
    a(
        table,
        "0101110100100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Hsetp2,
        MaxwellEmitter::Hsetp2R,
        InstProps::RA | InstProps::RB | InstProps::PD | InstProps::PDN | InstProps::PS,
    );
    a(
        table,
        "0111111x0xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Hsetp2,
        MaxwellEmitter::Hsetp2I,
        InstProps::RA | InstProps::IB | InstProps::PD | InstProps::PDN | InstProps::PS,
    );
    a(
        table,
        "0111111x1xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Hsetp2,
        MaxwellEmitter::Hsetp2C,
        InstProps::RA | InstProps::PD | InstProps::PDN | InstProps::PS,
    );
    a(
        table,
        "0101110010111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::I2f,
        MaxwellEmitter::I2fR,
        InstProps::RD | InstProps::RB,
    );
    a(
        table,
        "0011100x10111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::I2f,
        MaxwellEmitter::I2fI,
        InstProps::RD | InstProps::IB,
    );
    a(
        table,
        "0100110010111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::I2f,
        MaxwellEmitter::I2fC,
        InstProps::RD,
    );
    a(
        table,
        "0101110011100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::I2i,
        MaxwellEmitter::I2iR,
        InstProps::RD | InstProps::RB,
    );
    a(
        table,
        "0011100x11100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::I2i,
        MaxwellEmitter::I2iI,
        InstProps::RD | InstProps::IB,
    );
    a(
        table,
        "0100110011100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::I2i,
        MaxwellEmitter::I2iC,
        InstProps::RD,
    );
    a(
        table,
        "0101110000010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Iadd,
        MaxwellEmitter::IaddR,
        InstProps::RD | InstProps::RA | InstProps::RB,
    );
    a(
        table,
        "0011100x00010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Iadd,
        MaxwellEmitter::IaddI,
        InstProps::RD | InstProps::RA | InstProps::IB,
    );
    a(
        table,
        "0100110000010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Iadd,
        MaxwellEmitter::IaddC,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "0001110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Iadd32i,
        MaxwellEmitter::Iadd32i,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "010111001100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Iadd3,
        MaxwellEmitter::Iadd3R,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "0011100x1100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Iadd3,
        MaxwellEmitter::Iadd3I,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::RC,
    );
    a(
        table,
        "010011001100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Iadd3,
        MaxwellEmitter::Iadd3C,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "010110110100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Icmp,
        MaxwellEmitter::IcmpR,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "0011011x0100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Icmp,
        MaxwellEmitter::IcmpI,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::RC,
    );
    a(
        table,
        "010010110100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Icmp,
        MaxwellEmitter::IcmpC,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "010100110100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Icmp,
        MaxwellEmitter::IcmpRc,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "111000111001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Ide,
        MaxwellEmitter::Ide,
        InstProps::NO_PRED,
    );
    a(
        table,
        "0101001111111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Idp,
        MaxwellEmitter::IdpR,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "0101001111011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Idp,
        MaxwellEmitter::IdpC,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "010110100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Imad,
        MaxwellEmitter::ImadR,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "0011010x0xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Imad,
        MaxwellEmitter::ImadI,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::RC,
    );
    a(
        table,
        "010010100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Imad,
        MaxwellEmitter::ImadC,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "010100100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Imad,
        MaxwellEmitter::ImadRc,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "000100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Imad32i,
        MaxwellEmitter::Imad32i,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "010110101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Imadsp,
        MaxwellEmitter::ImadspR,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "0011010x1xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Imadsp,
        MaxwellEmitter::ImadspI,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::RC,
    );
    a(
        table,
        "010010101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Imadsp,
        MaxwellEmitter::ImadspC,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "010100101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Imadsp,
        MaxwellEmitter::ImadspRc,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "0101110000100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Imnmx,
        MaxwellEmitter::ImnmxR,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::PS,
    );
    a(
        table,
        "0011100x00100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Imnmx,
        MaxwellEmitter::ImnmxI,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::PS,
    );
    a(
        table,
        "0100110000100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Imnmx,
        MaxwellEmitter::ImnmxC,
        InstProps::RD | InstProps::RA | InstProps::PS,
    );
    a(
        table,
        "0101110000111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Imul,
        MaxwellEmitter::ImulR,
        InstProps::RD | InstProps::RA | InstProps::RB,
    );
    a(
        table,
        "0011100x00111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Imul,
        MaxwellEmitter::ImulI,
        InstProps::RD | InstProps::RA | InstProps::IB,
    );
    a(
        table,
        "0100110000111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Imul,
        MaxwellEmitter::ImulC,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "00011111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Imul32i,
        MaxwellEmitter::Imul32i,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "11100000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Ipa,
        MaxwellEmitter::Ipa,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "1110111111010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Isberd,
        MaxwellEmitter::Isberd,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "0101110000011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Iscadd,
        MaxwellEmitter::IscaddR,
        InstProps::RD | InstProps::RA | InstProps::RB,
    );
    a(
        table,
        "0011100x00011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Iscadd,
        MaxwellEmitter::IscaddI,
        InstProps::RD | InstProps::RA | InstProps::IB,
    );
    a(
        table,
        "0100110000011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Iscadd,
        MaxwellEmitter::IscaddC,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "000101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Iscadd32i,
        MaxwellEmitter::Iscadd32i,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "010110110101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Iset,
        MaxwellEmitter::IsetR,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::PS,
    );
    a(
        table,
        "0011011x0101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Iset,
        MaxwellEmitter::IsetI,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::PS,
    );
    a(
        table,
        "010010110101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Iset,
        MaxwellEmitter::IsetC,
        InstProps::RD | InstProps::RA | InstProps::PS,
    );
    a(
        table,
        "010110110110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Isetp,
        MaxwellEmitter::IsetpR,
        InstProps::RA | InstProps::RB | InstProps::PD | InstProps::PDN | InstProps::PS,
    );
    a(
        table,
        "0011011x0110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Isetp,
        MaxwellEmitter::IsetpI,
        InstProps::RA | InstProps::IB | InstProps::PD | InstProps::PDN | InstProps::PS,
    );
    a(
        table,
        "010010110110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Isetp,
        MaxwellEmitter::IsetpC,
        InstProps::RA | InstProps::PD | InstProps::PDN | InstProps::PS,
    );
    a(
        table,
        "111000100010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Jcal,
        MaxwellEmitter::Jcal,
        InstProps::BRA,
    );
    a(
        table,
        "111000100001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Jmp,
        MaxwellEmitter::Jmp,
        InstProps::RA | InstProps::BRA,
    );
    a(
        table,
        "111000100000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Jmx,
        MaxwellEmitter::Jmx,
        InstProps::RA | InstProps::BRA,
    );
    a(
        table,
        "111000110011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Kil,
        MaxwellEmitter::Kil,
        InstProps::BRA,
    );
    a(
        table,
        "100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Ld,
        MaxwellEmitter::Ld,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "1110111110010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Ldc,
        MaxwellEmitter::Ldc,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "1110111011010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Ldg,
        MaxwellEmitter::Ldg,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "1110111101000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Ldl,
        MaxwellEmitter::Ldl,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "1110111101001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Lds,
        MaxwellEmitter::Lds,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "0101101111010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Lea,
        MaxwellEmitter::LeaR,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::LPD,
    );
    a(
        table,
        "0011011x11010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Lea,
        MaxwellEmitter::LeaI,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::LPD,
    );
    a(
        table,
        "0100101111010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Lea,
        MaxwellEmitter::LeaC,
        InstProps::RD | InstProps::RA | InstProps::LPD,
    );
    a(
        table,
        "0101101111011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::LeaHi,
        MaxwellEmitter::LeaHiR,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC | InstProps::LPD,
    );
    a(
        table,
        "000110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::LeaHi,
        MaxwellEmitter::LeaHiC,
        InstProps::RD | InstProps::RA | InstProps::RC | InstProps::LPD,
    );
    a(
        table,
        "0101000011010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Lepc,
        MaxwellEmitter::Lepc,
        InstProps::NONE,
    );
    a(
        table,
        "111000110001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Longjmp,
        MaxwellEmitter::Longjmp,
        InstProps::BRA,
    );
    a(
        table,
        "0101110001000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Lop,
        MaxwellEmitter::LopR,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::LPD,
    );
    a(
        table,
        "0011100x01000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Lop,
        MaxwellEmitter::LopI,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::LPD,
    );
    a(
        table,
        "0100110001000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Lop,
        MaxwellEmitter::LopC,
        InstProps::RD | InstProps::RA | InstProps::LPD,
    );
    a(
        table,
        "0101101111100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Lop3,
        MaxwellEmitter::Lop3R,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC | InstProps::LPD,
    );
    a(
        table,
        "001111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Lop3,
        MaxwellEmitter::Lop3I,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::RC,
    );
    a(
        table,
        "0000001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Lop3,
        MaxwellEmitter::Lop3C,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "000001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Lop32i,
        MaxwellEmitter::Lop32i,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "1110111110011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Membar,
        MaxwellEmitter::Membar,
        InstProps::NONE,
    );
    a(
        table,
        "0101110010011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Mov,
        MaxwellEmitter::MovR,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "0011100x10011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Mov,
        MaxwellEmitter::MovI,
        InstProps::RD | InstProps::IB,
    );
    a(
        table,
        "0100110010011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Mov,
        MaxwellEmitter::MovC,
        InstProps::RD,
    );
    a(
        table,
        "000000010000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Mov32i,
        MaxwellEmitter::Mov32i,
        InstProps::RD,
    );
    a(
        table,
        "0101000010000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Mufu,
        MaxwellEmitter::Mufu,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "0101000010110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Nop,
        MaxwellEmitter::Nop,
        InstProps::NONE,
    );
    a(
        table,
        "1111101111100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Out,
        MaxwellEmitter::OutR,
        InstProps::RD | InstProps::RA | InstProps::RB,
    );
    a(
        table,
        "1111011x11100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Out,
        MaxwellEmitter::OutI,
        InstProps::RD | InstProps::RA | InstProps::IB,
    );
    a(
        table,
        "1110101111100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Out,
        MaxwellEmitter::OutC,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "0101110011101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::P2r,
        MaxwellEmitter::P2rR,
        InstProps::RD | InstProps::RA | InstProps::RB,
    );
    a(
        table,
        "0011100x11101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::P2r,
        MaxwellEmitter::P2rI,
        InstProps::RD | InstProps::RA | InstProps::IB,
    );
    a(
        table,
        "0100110011101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::P2r,
        MaxwellEmitter::P2rC,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "111000101010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Pbk,
        MaxwellEmitter::Pbk,
        InstProps::NO_PRED,
    );
    a(
        table,
        "111000101011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Pcnt,
        MaxwellEmitter::Pcnt,
        InstProps::NO_PRED,
    );
    a(
        table,
        "111000100011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Pexit,
        MaxwellEmitter::Pexit,
        InstProps::NONE,
    );
    a(
        table,
        "1110111111101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Pixld,
        MaxwellEmitter::Pixld,
        InstProps::RD | InstProps::RA | InstProps::VPD,
    );
    a(
        table,
        "111000101000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Plongjmp,
        MaxwellEmitter::Plongjmp,
        InstProps::BRA | InstProps::NO_PRED,
    );
    a(
        table,
        "0101110000001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Popc,
        MaxwellEmitter::PopcR,
        InstProps::RD | InstProps::RB,
    );
    a(
        table,
        "0011100x00001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Popc,
        MaxwellEmitter::PopcI,
        InstProps::RD | InstProps::IB,
    );
    a(
        table,
        "0100110000001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Popc,
        MaxwellEmitter::PopcC,
        InstProps::RD,
    );
    a(
        table,
        "111000100111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Pret,
        MaxwellEmitter::Pret,
        InstProps::NO_PRED,
    );
    a(
        table,
        "010110111100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Prmt,
        MaxwellEmitter::PrmtR,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "0011011x1100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Prmt,
        MaxwellEmitter::PrmtI,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::RC,
    );
    a(
        table,
        "010010111100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Prmt,
        MaxwellEmitter::PrmtC,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "010100111100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Prmt,
        MaxwellEmitter::PrmtRc,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "0101000010001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Pset,
        MaxwellEmitter::Pset,
        InstProps::RD | InstProps::PS,
    );
    a(
        table,
        "0101000010010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Psetp,
        MaxwellEmitter::Psetp,
        InstProps::PD | InstProps::PDN | InstProps::PS,
    );
    a(
        table,
        "1111000011000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::R2b,
        MaxwellEmitter::R2b,
        InstProps::RB,
    );
    a(
        table,
        "0101110011110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::R2p,
        MaxwellEmitter::R2pR,
        InstProps::RA | InstProps::RB,
    );
    a(
        table,
        "0011100x11110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::R2p,
        MaxwellEmitter::R2pI,
        InstProps::RA | InstProps::IB,
    );
    a(
        table,
        "0100110011110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::R2p,
        MaxwellEmitter::R2pC,
        InstProps::RA,
    );
    a(
        table,
        "111000111000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Ram,
        MaxwellEmitter::Ram,
        InstProps::NO_PRED,
    );
    a(
        table,
        "1110101111111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Red,
        MaxwellEmitter::Red,
        InstProps::RA | InstProps::RB2,
    );
    a(
        table,
        "111000110010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Ret,
        MaxwellEmitter::Ret,
        InstProps::BRA,
    );
    a(
        table,
        "0101110010010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Rro,
        MaxwellEmitter::RroR,
        InstProps::RD | InstProps::RB,
    );
    a(
        table,
        "0011100x10010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Rro,
        MaxwellEmitter::RroI,
        InstProps::RD | InstProps::IB,
    );
    a(
        table,
        "0100110010010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Rro,
        MaxwellEmitter::RroC,
        InstProps::RD,
    );
    a(
        table,
        "111000110110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Rtt,
        MaxwellEmitter::Rtt,
        InstProps::NO_PRED,
    );
    a(
        table,
        "1111000011001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::S2r,
        MaxwellEmitter::S2r,
        InstProps::RD,
    );
    a(
        table,
        "111000110111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Sam,
        MaxwellEmitter::Sam,
        InstProps::NO_PRED,
    );
    a(
        table,
        "0101110010100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Sel,
        MaxwellEmitter::SelR,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::PS,
    );
    a(
        table,
        "0011100x10100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Sel,
        MaxwellEmitter::SelI,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::PS,
    );
    a(
        table,
        "0100110010100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Sel,
        MaxwellEmitter::SelC,
        InstProps::RD | InstProps::RA | InstProps::PS,
    );
    a(
        table,
        "111000101110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Setcrsptr,
        MaxwellEmitter::Setcrsptr,
        InstProps::RA | InstProps::NO_PRED,
    );
    a(
        table,
        "111000101111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Setlmembase,
        MaxwellEmitter::Setlmembase,
        InstProps::RA | InstProps::NO_PRED,
    );
    a(
        table,
        "0101101111111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Shf,
        MaxwellEmitter::ShfLR,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "0101110011111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Shf,
        MaxwellEmitter::ShfRR,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "0011011x11111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Shf,
        MaxwellEmitter::ShfLI,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::RC,
    );
    a(
        table,
        "0011100x11111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Shf,
        MaxwellEmitter::ShfRI,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::RC,
    );
    a(
        table,
        "1110111100010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Shfl,
        MaxwellEmitter::Shfl,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC | InstProps::LPD,
    );
    a(
        table,
        "0101110001001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Shl,
        MaxwellEmitter::ShlR,
        InstProps::RD | InstProps::RA | InstProps::RB,
    );
    a(
        table,
        "0011100x01001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Shl,
        MaxwellEmitter::ShlI,
        InstProps::RD | InstProps::RA | InstProps::IB,
    );
    a(
        table,
        "0100110001001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Shl,
        MaxwellEmitter::ShlC,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "0101110000101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Shr,
        MaxwellEmitter::ShrR,
        InstProps::RD | InstProps::RA | InstProps::RB,
    );
    a(
        table,
        "0011100x00101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Shr,
        MaxwellEmitter::ShrI,
        InstProps::RD | InstProps::RA | InstProps::IB,
    );
    a(
        table,
        "0100110000101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Shr,
        MaxwellEmitter::ShrC,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "111000101001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Ssy,
        MaxwellEmitter::Ssy,
        InstProps::NO_PRED,
    );
    a(
        table,
        "101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::St,
        MaxwellEmitter::St,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "1110111011011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Stg,
        MaxwellEmitter::Stg,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "1110111101010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Stl,
        MaxwellEmitter::Stl,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "1110111010100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Stp,
        MaxwellEmitter::Stp,
        InstProps::NO_PRED,
    );
    a(
        table,
        "1110111101011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Sts,
        MaxwellEmitter::Sts,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "1110101001110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::SuatomB,
        MaxwellEmitter::SuatomB,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "11101010x0xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Suatom,
        MaxwellEmitter::Suatom,
        InstProps::RD | InstProps::RA | InstProps::RB,
    );
    a(
        table,
        "1110101110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::SuatomB2,
        MaxwellEmitter::SuatomB2,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "1110101011010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::SuatomCasB,
        MaxwellEmitter::SuatomCasB,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC | InstProps::SPD,
    );
    a(
        table,
        "1110101x1xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::SuatomCas,
        MaxwellEmitter::SuatomCas,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::SPD,
    );
    a(
        table,
        "1110101100010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::SuldDB,
        MaxwellEmitter::SuldDB,
        InstProps::RD | InstProps::RA | InstProps::RC | InstProps::SPD | InstProps::TEX_B,
    );
    a(
        table,
        "1110101100011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::SuldD,
        MaxwellEmitter::SuldD,
        InstProps::RD | InstProps::RA | InstProps::SPD | InstProps::TEX,
    );
    a(
        table,
        "1110101100000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::SuldB,
        MaxwellEmitter::SuldB,
        InstProps::RD | InstProps::RA | InstProps::RC | InstProps::SPD | InstProps::TEX_B,
    );
    a(
        table,
        "1110101100001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Suld,
        MaxwellEmitter::Suld,
        InstProps::RD | InstProps::RA | InstProps::SPD | InstProps::TEX,
    );
    a(
        table,
        "1110101101010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::SuredB,
        MaxwellEmitter::SuredB,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "1110101101011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Sured,
        MaxwellEmitter::Sured,
        InstProps::RD | InstProps::RA,
    );
    a(
        table,
        "1110101100110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::SustDB,
        MaxwellEmitter::SustDB,
        InstProps::RD | InstProps::RA | InstProps::RC | InstProps::TEX_B,
    );
    a(
        table,
        "1110101100111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::SustD,
        MaxwellEmitter::SustD,
        InstProps::RD | InstProps::RA | InstProps::TEX,
    );
    a(
        table,
        "1110101100100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::SustB,
        MaxwellEmitter::SustB,
        InstProps::RD | InstProps::RA | InstProps::RC | InstProps::TEX_B,
    );
    a(
        table,
        "1110101100101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Sust,
        MaxwellEmitter::Sust,
        InstProps::RD | InstProps::RA | InstProps::TEX,
    );
    a(
        table,
        "1111000011111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Sync,
        MaxwellEmitter::Sync,
        InstProps::BRA,
    );
    a(
        table,
        "11000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Tex,
        MaxwellEmitter::Tex,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::TPD | InstProps::TEX,
    );
    a(
        table,
        "1101111010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::TexB,
        MaxwellEmitter::TexB,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::TPD | InstProps::TEX_B,
    );
    a(
        table,
        "1101100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Texs,
        MaxwellEmitter::Texs,
        InstProps::RD | InstProps::RD2 | InstProps::RA | InstProps::RB | InstProps::TEX,
    );
    a(
        table,
        "1101000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::TexsF16,
        MaxwellEmitter::TexsF16,
        InstProps::RD | InstProps::RD2 | InstProps::RA | InstProps::RB | InstProps::TEX,
    );
    a(
        table,
        "11011100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Tld,
        MaxwellEmitter::Tld,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::TPD | InstProps::TEX,
    );
    a(
        table,
        "11011101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::TldB,
        MaxwellEmitter::TldB,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::TPD | InstProps::TEX_B,
    );
    a(
        table,
        "1101101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Tlds,
        MaxwellEmitter::Tlds,
        InstProps::RD | InstProps::RD2 | InstProps::RA | InstProps::RB | InstProps::TEX,
    );
    a(
        table,
        "1101001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::TldsF16,
        MaxwellEmitter::TldsF16,
        InstProps::RD | InstProps::RD2 | InstProps::RA | InstProps::RB | InstProps::TEX,
    );
    a(
        table,
        "110010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Tld4,
        MaxwellEmitter::Tld4,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::TPD | InstProps::TEX,
    );
    a(
        table,
        "1101111011xxxxxxxxxxxxx0xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Tld4B,
        MaxwellEmitter::Tld4B,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::TPD | InstProps::TEX_B,
    );
    a(
        table,
        "1101111100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Tld4s,
        MaxwellEmitter::Tld4s,
        InstProps::RD | InstProps::RD2 | InstProps::RA | InstProps::RB | InstProps::TEX,
    );
    a(
        table,
        "1101111110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Tld4sF16,
        MaxwellEmitter::Tld4sF16,
        InstProps::RD | InstProps::RD2 | InstProps::RA | InstProps::RB | InstProps::TEX,
    );
    a(
        table,
        "1101111101011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Tmml,
        MaxwellEmitter::Tmml,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::TEX,
    );
    a(
        table,
        "1101111101100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::TmmlB,
        MaxwellEmitter::TmmlB,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::TEX_B,
    );
    a(
        table,
        "1101111101000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Txa,
        MaxwellEmitter::Txa,
        InstProps::RD | InstProps::RA | InstProps::TEX,
    );
    a(
        table,
        "110111100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Txd,
        MaxwellEmitter::Txd,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::TPD | InstProps::TEX,
    );
    a(
        table,
        "1101111001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::TxdB,
        MaxwellEmitter::TxdB,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::TPD | InstProps::TEX_B,
    );
    a(
        table,
        "1101111101001xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Txq,
        MaxwellEmitter::Txq,
        InstProps::RD | InstProps::RA | InstProps::TEX,
    );
    a(
        table,
        "1101111101010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::TxqB,
        MaxwellEmitter::TxqB,
        InstProps::RD | InstProps::RA | InstProps::TEX_B,
    );
    a(
        table,
        "01010100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Vabsdiff,
        MaxwellEmitter::Vabsdiff,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "010100000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Vabsdiff4,
        MaxwellEmitter::Vabsdiff4,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "001000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Vadd,
        MaxwellEmitter::Vadd,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "01011111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Vmad,
        MaxwellEmitter::Vmad,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "0011101xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Vmnmx,
        MaxwellEmitter::Vmnmx,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "0101000011011xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Vote,
        MaxwellEmitter::Vote,
        InstProps::RD | InstProps::VPD | InstProps::PS,
    );
    a(
        table,
        "0101000011100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Votevtg,
        MaxwellEmitter::Votevtg,
        InstProps::NONE,
    );
    a(
        table,
        "0100000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Vset,
        MaxwellEmitter::Vset,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "0101000011110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Vsetp,
        MaxwellEmitter::Vsetp,
        InstProps::RA | InstProps::RB | InstProps::PD | InstProps::PDN | InstProps::PS,
    );
    a(
        table,
        "01010111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Vshl,
        MaxwellEmitter::Vshl,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "01010110xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Vshr,
        MaxwellEmitter::Vshr,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "0101101100xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Xmad,
        MaxwellEmitter::XmadR,
        InstProps::RD | InstProps::RA | InstProps::RB | InstProps::RC,
    );
    a(
        table,
        "0011011x00xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Xmad,
        MaxwellEmitter::XmadI,
        InstProps::RD | InstProps::RA | InstProps::IB | InstProps::RC,
    );
    a(
        table,
        "0100111xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Xmad,
        MaxwellEmitter::XmadC,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
    a(
        table,
        "010100010xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        InstName::Xmad,
        MaxwellEmitter::XmadRc,
        InstProps::RD | InstProps::RA | InstProps::RC,
    );
}

#[derive(Debug, Clone, Copy)]
struct AmpereTableEntry {
    name: InstName,
    emitter: AmpereEmitter,
    props: InstProps,
    uniform_guard: bool,
    writes_rd: bool,
}

struct AmpereTables {
    exact: Box<[Option<AmpereTableEntry>]>,
    alu: Box<[Option<AmpereTableEntry>]>,
}

static AMPERE_TABLES: OnceLock<AmpereTables> = OnceLock::new();

fn ampere_tables() -> &'static AmpereTables {
    AMPERE_TABLES.get_or_init(|| {
        let mut exact = vec![None; 4096].into_boxed_slice();
        let mut alu = vec![None; 512].into_boxed_slice();
        populate_ampere_tables(&mut exact, &mut alu);
        AmpereTables { exact, alu }
    })
}

/// MIT Ampere SM86 opcode metadata lookup table (`AmpereTable` in `InstEmitAmpere.cs`).
pub struct AmpereTable;

impl AmpereTable {
    #[inline]
    fn lookup(opcode: i32) -> Option<AmpereTableEntry> {
        let tables = ampere_tables();
        let op12 = (opcode as usize) & 0xfff;
        if let Some(entry) = tables.exact[op12] {
            return Some(entry);
        }
        tables.alu[op12 & 0x1ff]
    }

    /// Decode one Ampere 128-bit instruction pair into an [`InstOp`].
    #[inline]
    pub fn get_op(address: u64, lo: u64, hi: u64) -> InstOp {
        let opcode = (lo & 0xfff) as i32;
        if let Some(e) = Self::lookup(opcode) {
            InstOp::new_ampere(address, lo, hi, e.name, e.emitter, e.props)
        } else {
            InstOp::new_ampere(
                address,
                lo,
                hi,
                InstName::Invalid,
                AmpereEmitter::Unsupported,
                InstProps::NONE,
            )
        }
    }

    /// Return `true` when `opcode` is a uniform-datapath instruction guarded by a uniform predicate.
    #[inline]
    pub fn has_uniform_guard(opcode: i32) -> bool {
        Self::lookup(opcode).is_some_and(|e| e.uniform_guard)
    }

    /// Return `true` when `x` reads a constant buffer word with its bank in bits 54..59.
    #[inline]
    pub fn reads_constant_bank(x: AmpereOp) -> bool {
        let op = x.opcode();
        if matches!(op, ampere_opcodes::LDC | 0xab9 | 0xabb) {
            return true;
        }
        let tables = ampere_tables();
        let op12 = (op as usize) & 0xfff;
        if tables.exact[op12].is_some() {
            return false;
        }
        tables.alu[op12 & 0x1ff].is_some_and(|e| !e.uniform_guard && matches!(x.form(), 3 | 5))
    }

    /// Return `true` when `opcode` writes its `Rd` destination register (unknown opcodes default to `true`).
    #[inline]
    pub fn writes_rd(opcode: i32) -> bool {
        Self::lookup(opcode).is_none_or(|e| e.writes_rd)
    }
}

fn populate_ampere_tables(
    exact: &mut [Option<AmpereTableEntry>],
    alu: &mut [Option<AmpereTableEntry>],
) {
    let mut x = |opcode: i32,
                 name: InstName,
                 emitter: AmpereEmitter,
                 props: InstProps,
                 uniform_guard: bool,
                 writes_rd: bool| {
        exact[(opcode as usize) & 0xfff] = Some(AmpereTableEntry {
            name,
            emitter,
            props,
            uniform_guard,
            writes_rd,
        });
    };
    let mut a =
        |op9: i32, name: InstName, emitter: AmpereEmitter, uniform_guard: bool, writes_rd: bool| {
            alu[(op9 as usize) & 0x1ff] = Some(AmpereTableEntry {
                name,
                emitter,
                props: InstProps::NONE,
                uniform_guard,
                writes_rd,
            });
        };
    x(
        ampere_opcodes::BRA,
        InstName::Bra,
        AmpereEmitter::ABra,
        InstProps::BRA,
        false,
        false,
    );
    x(
        ampere_opcodes::BRX,
        InstName::Brx,
        AmpereEmitter::ABrx,
        InstProps::BRA,
        false,
        false,
    );
    x(
        ampere_opcodes::BRXU,
        InstName::Brx,
        AmpereEmitter::ABrx,
        InstProps::BRA,
        false,
        false,
    );
    x(
        ampere_opcodes::EXIT,
        InstName::Exit,
        AmpereEmitter::AExit,
        InstProps::BRA,
        false,
        false,
    );
    x(
        ampere_opcodes::KILL,
        InstName::Kil,
        AmpereEmitter::AKill,
        InstProps::BRA,
        false,
        false,
    );
    x(
        ampere_opcodes::RET,
        InstName::Ret,
        AmpereEmitter::ARet,
        InstProps::BRA,
        false,
        false,
    );
    x(
        ampere_opcodes::CALL,
        InstName::Cal,
        AmpereEmitter::ACall,
        InstProps::BRA,
        false,
        false,
    );
    x(
        0x918,
        InstName::Nop,
        AmpereEmitter::ANop,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x91a,
        InstName::Nop,
        AmpereEmitter::ANop,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x945,
        InstName::Nop,
        AmpereEmitter::ANop,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x941,
        InstName::Nop,
        AmpereEmitter::ANop,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x942,
        InstName::Nop,
        AmpereEmitter::ANop,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x946,
        InstName::Nop,
        AmpereEmitter::ANop,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x948,
        InstName::Nop,
        AmpereEmitter::ANop,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x9ab,
        InstName::Nop,
        AmpereEmitter::ANop,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x355,
        InstName::Nop,
        AmpereEmitter::ANop,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x356,
        InstName::Nop,
        AmpereEmitter::ANop,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0xf55,
        InstName::Nop,
        AmpereEmitter::ANop,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0xf56,
        InstName::Nop,
        AmpereEmitter::ANop,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x882,
        InstName::Mov,
        AmpereEmitter::AUMov,
        InstProps::NONE,
        true,
        true,
    );
    x(
        0x883,
        InstName::P2r,
        AmpereEmitter::AUp2ur,
        InstProps::NONE,
        true,
        true,
    );
    x(
        0xc82,
        InstName::Mov,
        AmpereEmitter::AUMov,
        InstProps::NONE,
        true,
        true,
    );
    x(
        0x805,
        InstName::Cs2r,
        AmpereEmitter::ACs2r,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x919,
        InstName::S2r,
        AmpereEmitter::AS2r,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x925,
        InstName::Pixld,
        AmpereEmitter::APixelCovered,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x9c3,
        InstName::S2r,
        AmpereEmitter::AS2r,
        InstProps::NONE,
        true,
        true,
    );
    x(
        0x3c2,
        InstName::Mov,
        AmpereEmitter::AR2ur,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0xab9,
        InstName::Ldc,
        AmpereEmitter::AUldc,
        InstProps::NONE,
        true,
        true,
    );
    x(
        0xabb,
        InstName::Ldc,
        AmpereEmitter::AUldc,
        InstProps::NONE,
        true,
        true,
    );
    x(
        ampere_opcodes::LDC,
        InstName::Ldc,
        AmpereEmitter::ALdc,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x582,
        InstName::Ldc,
        AmpereEmitter::ALdcBindless,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x822,
        InstName::Fswzadd,
        AmpereEmitter::AFswzadd,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x804,
        InstName::R2p,
        AmpereEmitter::AR2p,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x204,
        InstName::R2p,
        AmpereEmitter::AR2p,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x803,
        InstName::P2r,
        AmpereEmitter::AP2r,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x203,
        InstName::P2r,
        AmpereEmitter::AP2r,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x81c,
        InstName::Psetp,
        AmpereEmitter::APlop3,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x89c,
        InstName::Psetp,
        AmpereEmitter::APlop3,
        InstProps::NONE,
        true,
        false,
    );
    x(
        0x21f,
        InstName::Psetp,
        AmpereEmitter::APlop3Sign,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x80d,
        InstName::Isetp,
        AmpereEmitter::AGuardCull,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x806,
        InstName::Vote,
        AmpereEmitter::AVote,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x886,
        InstName::Vote,
        AmpereEmitter::AVote,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x389,
        InstName::Shfl,
        AmpereEmitter::AShfl,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x589,
        InstName::Shfl,
        AmpereEmitter::AShfl,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x989,
        InstName::Shfl,
        AmpereEmitter::AShfl,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0xf89,
        InstName::Shfl,
        AmpereEmitter::AShfl,
        InstProps::NONE,
        false,
        true,
    );
    x(
        ampere_opcodes::IPA,
        InstName::Ipa,
        AmpereEmitter::AIpa,
        InstProps::NONE,
        false,
        true,
    );
    x(
        ampere_opcodes::IPA_IDX,
        InstName::Ipa,
        AmpereEmitter::AIpa,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x3ad,
        InstName::Ipa,
        AmpereEmitter::ALdTram,
        InstProps::NONE,
        false,
        true,
    );
    x(
        ampere_opcodes::ALD,
        InstName::Ald,
        AmpereEmitter::AAld,
        InstProps::NONE,
        false,
        true,
    );
    x(
        ampere_opcodes::AST,
        InstName::Ast,
        AmpereEmitter::AAst,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x920,
        InstName::Al2p,
        AmpereEmitter::AAl2p,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x981,
        InstName::Ldg,
        AmpereEmitter::ALdg,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x381,
        InstName::Ldg,
        AmpereEmitter::ALdg,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0xf8c,
        InstName::Atoms,
        AmpereEmitter::AAtoms,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x986,
        InstName::Stg,
        AmpereEmitter::AStg,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x386,
        InstName::Stg,
        AmpereEmitter::AStg,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x98e,
        InstName::Red,
        AmpereEmitter::ARed,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x9a8,
        InstName::Atom,
        AmpereEmitter::AAtomg,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x3a8,
        InstName::Atom,
        AmpereEmitter::AAtomg,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x3a9,
        InstName::Atom,
        AmpereEmitter::AAtomgCas,
        InstProps::NONE,
        false,
        true,
    );
    x(
        ampere_opcodes::LDL,
        InstName::Ldl,
        AmpereEmitter::ALdLocalShared,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x984,
        InstName::Lds,
        AmpereEmitter::ALdLocalShared,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x387,
        InstName::Stl,
        AmpereEmitter::AStLocalShared,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x987,
        InstName::Stl,
        AmpereEmitter::AStLocalShared,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x388,
        InstName::Sts,
        AmpereEmitter::AStLocalShared,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x988,
        InstName::Sts,
        AmpereEmitter::AStLocalShared,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x38c,
        InstName::Atoms,
        AmpereEmitter::AAtoms,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x38d,
        InstName::Atoms,
        AmpereEmitter::AAtomsCas,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x992,
        InstName::Membar,
        AmpereEmitter::AMembar,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x9ab,
        InstName::Membar,
        AmpereEmitter::AErrbar,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0xb60,
        InstName::Tex,
        AmpereEmitter::ATex,
        InstProps::TEX,
        false,
        true,
    );
    x(
        0x361,
        InstName::Tex,
        AmpereEmitter::ATex,
        InstProps::TEX,
        false,
        true,
    );
    x(
        0x364,
        InstName::Tld4,
        AmpereEmitter::ATex,
        InstProps::TEX,
        false,
        true,
    );
    x(
        0x367,
        InstName::Tld,
        AmpereEmitter::ATex,
        InstProps::TEX,
        false,
        true,
    );
    x(
        0xf60,
        InstName::Tex,
        AmpereEmitter::ATex,
        InstProps::TEX,
        false,
        true,
    );
    x(
        0xf63,
        InstName::Tld4,
        AmpereEmitter::ATex,
        InstProps::TEX,
        false,
        true,
    );
    x(
        0xf66,
        InstName::Tld,
        AmpereEmitter::ATex,
        InstProps::TEX,
        false,
        true,
    );
    x(
        0xf6c,
        InstName::Txd,
        AmpereEmitter::ATex,
        InstProps::TEX,
        false,
        true,
    );
    x(
        0xf69,
        InstName::Tmml,
        AmpereEmitter::ATex,
        InstProps::TEX,
        false,
        true,
    );
    x(
        0x36a,
        InstName::Tmml,
        AmpereEmitter::ATex,
        InstProps::TEX,
        false,
        true,
    );
    x(
        0xb66,
        InstName::Tld,
        AmpereEmitter::ATex,
        InstProps::TEX,
        false,
        true,
    );
    x(
        0xb63,
        InstName::Tld4,
        AmpereEmitter::ATex,
        InstProps::TEX,
        false,
        true,
    );
    x(
        0xb69,
        InstName::Tmml,
        AmpereEmitter::ATex,
        InstProps::TEX,
        false,
        true,
    );
    x(
        0xb6c,
        InstName::Txd,
        AmpereEmitter::ATex,
        InstProps::TEX,
        false,
        true,
    );
    x(
        0x36d,
        InstName::Txd,
        AmpereEmitter::ATex,
        InstProps::TEX,
        false,
        true,
    );
    x(
        0xb6f,
        InstName::Txq,
        AmpereEmitter::ATxq,
        InstProps::TEX,
        false,
        true,
    );
    x(
        0x370,
        InstName::Txq,
        AmpereEmitter::ATxq,
        InstProps::TEX,
        false,
        true,
    );
    x(
        0xf6f,
        InstName::Txq,
        AmpereEmitter::ATxq,
        InstProps::TEX,
        false,
        true,
    );
    x(
        0xb97,
        InstName::Suld,
        AmpereEmitter::ASurface,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0xb99,
        InstName::Suld,
        AmpereEmitter::ASurface,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0xb9b,
        InstName::Sust,
        AmpereEmitter::ASurface,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0xb9d,
        InstName::Sust,
        AmpereEmitter::ASurface,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x593,
        InstName::Suatom,
        AmpereEmitter::ASuatom,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x595,
        InstName::Suatom,
        AmpereEmitter::ASuatomCas,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x59f,
        InstName::Sured,
        AmpereEmitter::ASured,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x998,
        InstName::Suld,
        AmpereEmitter::ASurface,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x99a,
        InstName::Suld,
        AmpereEmitter::ASurface,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x99c,
        InstName::Sust,
        AmpereEmitter::ASurface,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x99e,
        InstName::Sust,
        AmpereEmitter::ASurface,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x394,
        InstName::Suatom,
        AmpereEmitter::ASuatom,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x396,
        InstName::Suatom,
        AmpereEmitter::ASuatomCas,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x3a0,
        InstName::Sured,
        AmpereEmitter::ASured,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0xb1d,
        InstName::Bar,
        AmpereEmitter::ABar,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x923,
        InstName::Isberd,
        AmpereEmitter::AIsberd,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x34e,
        InstName::Lepc,
        AmpereEmitter::ALepc,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x357,
        InstName::Nop,
        AmpereEmitter::ANop,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x957,
        InstName::Nop,
        AmpereEmitter::ANop,
        InstProps::NONE,
        false,
        false,
    );
    x(
        0x23c,
        InstName::Hfma2,
        AmpereEmitter::AHmma,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x237,
        InstName::Imad,
        AmpereEmitter::AImma,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x83b,
        InstName::Lds,
        AmpereEmitter::ALdsm,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x23a,
        InstName::Mov,
        AmpereEmitter::AMovm,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x3a1,
        InstName::Vote,
        AmpereEmitter::AMatch,
        InstProps::NONE,
        false,
        true,
    );
    x(
        0x3c4,
        InstName::Vote,
        AmpereEmitter::ARedux,
        InstProps::NONE,
        false,
        false,
    );
    a(0x021, InstName::Fadd, AmpereEmitter::AFadd, false, true);
    a(0x020, InstName::Fmul, AmpereEmitter::AFmul, false, true);
    a(0x023, InstName::Ffma, AmpereEmitter::AFfma, false, true);
    a(0x029, InstName::Dadd, AmpereEmitter::ADadd, false, true);
    a(0x028, InstName::Dmul, AmpereEmitter::ADmul, false, true);
    a(0x02b, InstName::Dfma, AmpereEmitter::ADfma, false, true);
    a(0x02a, InstName::Dsetp, AmpereEmitter::ADsetp, false, false);
    a(0x009, InstName::Fmnmx, AmpereEmitter::AFmnmx, false, true);
    a(0x00a, InstName::Fset, AmpereEmitter::AFset, false, true);
    a(0x00b, InstName::Fsetp, AmpereEmitter::AFsetp, false, false);
    a(0x008, InstName::Sel, AmpereEmitter::AFsel, false, true);
    a(0x108, InstName::Mufu, AmpereEmitter::AMufu, false, true);
    a(0x105, InstName::F2i, AmpereEmitter::AF2i, false, true);
    a(0x106, InstName::I2f, AmpereEmitter::AI2f, false, true);
    a(0x111, InstName::F2i, AmpereEmitter::AF2i64, false, true);
    a(0x112, InstName::I2f, AmpereEmitter::AI2f64, false, true);
    a(0x045, InstName::I2f, AmpereEmitter::AI2fp, false, true);
    a(0x043, InstName::F2i, AmpereEmitter::AF2ip, false, true);
    a(0x107, InstName::F2f, AmpereEmitter::AFrnd, false, true);
    a(0x113, InstName::F2f, AmpereEmitter::AFrnd, false, true);
    a(0x104, InstName::F2f, AmpereEmitter::AF2f, false, true);
    a(0x110, InstName::F2f, AmpereEmitter::AF2f, false, true);
    a(0x03e, InstName::F2f, AmpereEmitter::AF2fp, false, true);
    a(0x030, InstName::Hadd2, AmpereEmitter::AHadd2, false, true);
    a(0x032, InstName::Hmul2, AmpereEmitter::AHmul2, false, true);
    a(0x031, InstName::Hfma2, AmpereEmitter::AHfma2, false, true);
    a(0x002, InstName::Mov, AmpereEmitter::AMov, false, true);
    a(0x007, InstName::Sel, AmpereEmitter::ASel, false, true);
    a(0x087, InstName::Sel, AmpereEmitter::ASel, true, true);
    a(0x00c, InstName::Isetp, AmpereEmitter::AIsetp, false, false);
    a(0x08c, InstName::Isetp, AmpereEmitter::AIsetp, true, false);
    a(0x010, InstName::Iadd3, AmpereEmitter::AIadd3, false, true);
    a(0x090, InstName::Iadd3, AmpereEmitter::AIadd3, true, true);
    a(0x024, InstName::Imad, AmpereEmitter::AImad, false, true);
    a(0x0a4, InstName::Imad, AmpereEmitter::AImad, true, true);
    a(0x025, InstName::Imad, AmpereEmitter::AImadWide, false, true);
    a(0x027, InstName::Imad, AmpereEmitter::AImadHi, false, true);
    a(0x0a5, InstName::Imad, AmpereEmitter::AImadWide, true, true);
    a(0x012, InstName::Lop3, AmpereEmitter::ALop3, false, true);
    a(0x092, InstName::Lop3, AmpereEmitter::ALop3, true, true);
    a(0x019, InstName::Shf, AmpereEmitter::AShf, false, true);
    a(0x099, InstName::Shf, AmpereEmitter::AShf, true, true);
    a(0x011, InstName::Lea, AmpereEmitter::ALea, false, true);
    a(0x091, InstName::Lea, AmpereEmitter::ALea, true, true);
    a(0x017, InstName::Imnmx, AmpereEmitter::AImnmx, false, true);
    a(0x085, InstName::Imnmx, AmpereEmitter::AImnmx, true, true);
    a(0x013, InstName::I2i, AmpereEmitter::AIabs, false, true);
    a(0x038, InstName::I2i, AmpereEmitter::AI2i, false, true);
    a(0x016, InstName::Prmt, AmpereEmitter::APrmt, false, true);
    a(0x096, InstName::Prmt, AmpereEmitter::APrmt, true, true);
    a(0x109, InstName::Popc, AmpereEmitter::APopc, false, true);
    a(0x0bf, InstName::Popc, AmpereEmitter::APopc, true, true);
    a(0x100, InstName::Flo, AmpereEmitter::AFlo, false, true);
    a(0x0bd, InstName::Flo, AmpereEmitter::AFlo, true, true);
    a(0x101, InstName::Flo, AmpereEmitter::ABrev, false, true);
    a(0x0be, InstName::Flo, AmpereEmitter::ABrev, true, true);
    a(0x01a, InstName::Bfe, AmpereEmitter::ASgxt, false, true);
    a(0x09a, InstName::Bfe, AmpereEmitter::ASgxt, true, true);
    a(0x01b, InstName::Bfe, AmpereEmitter::ABmsk, false, true);
    a(0x124, InstName::Out, AmpereEmitter::AOut, false, true);
    a(
        0x034,
        InstName::Hsetp2,
        AmpereEmitter::AHsetp2,
        false,
        false,
    );
    a(0x033, InstName::Hset2, AmpereEmitter::AHset2, false, true);
    a(0x040, InstName::Hadd2, AmpereEmitter::AHmnmx2, false, true);
}
