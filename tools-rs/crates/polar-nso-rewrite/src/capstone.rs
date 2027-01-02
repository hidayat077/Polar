//! Safe RAII Capstone 5 AArch64 disassembler wrapper built directly on `capstone-sys`.
//!
//! Uses a single reusable `cs_insn` allocation per `Arm64Disasm` handle via `cs_disasm_iter`
//! so hot scan loops perform zero heap allocations per instruction, and frees both `cs_insn`
//! and `csh` cleanly on `Drop`.

use std::ffi::CStr;

use capstone_sys::{
    arm64_extender, arm64_op_type, arm64_reg, arm64_shifter, cs_arch, cs_close, cs_disasm_iter,
    cs_err, cs_free, cs_group_type, cs_insn, cs_insn_group, cs_malloc, cs_mode, cs_open,
    cs_opt_type, cs_opt_value, cs_option, cs_reg_name, cs_regs, cs_regs_access, cs_version, csh,
};
use polar_core::{PolarError, Result};

/// Common instruction group IDs matching Capstone 5 `CS_GRP_*`.
pub const GRP_JUMP: u8 = cs_group_type::CS_GRP_JUMP as u8;
pub const GRP_CALL: u8 = cs_group_type::CS_GRP_CALL as u8;
pub const GRP_RET: u8 = cs_group_type::CS_GRP_RET as u8;
pub const GRP_INT: u8 = cs_group_type::CS_GRP_INT as u8;
pub const GRP_BRANCH_RELATIVE: u8 = cs_group_type::CS_GRP_BRANCH_RELATIVE as u8;

/// Capstone 5 register ID for `sp`.
pub const REG_SP: u16 = arm64_reg::ARM64_REG_SP as u16;

/// Memory operand of an AArch64 instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Arm64Mem {
    pub base: u16,
    pub index: u16,
    pub disp: i32,
}

/// Shift qualifier on an AArch64 operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Arm64Shift {
    pub is_lsl: bool,
    pub raw_type: u32,
    pub value: u32,
}

/// Extender qualifier on an AArch64 operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Arm64Ext {
    Invalid,
    Uxtb,
    Uxth,
    Uxtw,
    Uxtx,
    Sxtb,
    Sxth,
    Sxtw,
    Sxtx,
}

impl From<arm64_extender> for Arm64Ext {
    fn from(ext: arm64_extender) -> Self {
        match ext {
            arm64_extender::ARM64_EXT_INVALID => Self::Invalid,
            arm64_extender::ARM64_EXT_UXTB => Self::Uxtb,
            arm64_extender::ARM64_EXT_UXTH => Self::Uxth,
            arm64_extender::ARM64_EXT_UXTW => Self::Uxtw,
            arm64_extender::ARM64_EXT_UXTX => Self::Uxtx,
            arm64_extender::ARM64_EXT_SXTB => Self::Sxtb,
            arm64_extender::ARM64_EXT_SXTH => Self::Sxth,
            arm64_extender::ARM64_EXT_SXTW => Self::Sxtw,
            arm64_extender::ARM64_EXT_SXTX => Self::Sxtx,
        }
    }
}

/// Decoded AArch64 operand kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Arm64OpKind {
    Reg(u16),
    Imm(i64),
    Mem(Arm64Mem),
    Other,
}

/// Decoded AArch64 operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Arm64Op {
    pub kind: Arm64OpKind,
    pub shift: Arm64Shift,
    pub ext: Arm64Ext,
}

impl Arm64Op {
    pub fn reg(&self) -> Option<u16> {
        match self.kind {
            Arm64OpKind::Reg(r) => Some(r),
            _ => None,
        }
    }

    pub fn imm(&self) -> Option<i64> {
        match self.kind {
            Arm64OpKind::Imm(v) => Some(v),
            _ => None,
        }
    }

    pub fn mem(&self) -> Option<Arm64Mem> {
        match self.kind {
            Arm64OpKind::Mem(m) => Some(m),
            _ => None,
        }
    }
}

/// Compact owned representation of one decoded AArch64 instruction (with details).
#[derive(Debug, Clone)]
pub struct Arm64Insn {
    pub address: u64,
    pub word: u32,
    pub mnemonic: String,
    pub op_str: String,
    pub operands: Vec<Arm64Op>,
    pub regs_read: Vec<u16>,
    pub regs_write: Vec<u16>,
    pub groups: [u8; 8],
    pub groups_count: u8,
    pub writeback: bool,
    pub update_flags: bool,
}

impl Arm64Insn {
    /// True if this instruction belongs to Capstone group `g` (e.g. `GRP_JUMP`).
    pub fn has_group(&self, g: u8) -> bool {
        self.groups[..usize::from(self.groups_count)].contains(&g)
    }

    /// Immediate target of the last operand, if it is an `Imm`.
    pub fn last_imm(&self) -> Option<i64> {
        self.operands.last().and_then(Arm64Op::imm)
    }

    /// True if this instruction is a control-flow instruction (`JUMP`, `CALL`, `RET`, `INT`).
    pub fn is_control(&self) -> bool {
        self.has_group(GRP_JUMP)
            || self.has_group(GRP_CALL)
            || self.has_group(GRP_RET)
            || self.has_group(GRP_INT)
    }
}

/// Return the bundled Capstone `(major, minor)` version.
pub fn capstone_version() -> (u32, u32) {
    let mut major = 0;
    let mut minor = 0;
    // SAFETY: valid pointers to stack integers.
    unsafe {
        let _ = cs_version(&mut major, &mut minor);
    }
    (major as u32, minor as u32)
}

/// RAII Capstone 5 AArch64 disassembler handle with a reusable `cs_insn` buffer.
///
/// Not `Sync`; create one per worker thread (e.g., inside `rayon` closures).
pub struct Arm64Disasm {
    handle: csh,
    insn: *mut cs_insn,
    detail: bool,
}

// SAFETY: A Capstone handle + its owned `cs_insn` are independent per-instance C state
// with no thread-local affinity; transferring ownership across threads is safe.
unsafe impl Send for Arm64Disasm {}

impl Drop for Arm64Disasm {
    fn drop(&mut self) {
        if !self.insn.is_null() {
            // SAFETY: `self.insn` was allocated via `cs_malloc(self.handle)` and has not been freed.
            unsafe {
                cs_free(self.insn, 1);
            }
            self.insn = std::ptr::null_mut();
        }
        if self.handle != 0 {
            // SAFETY: `self.handle` was opened via `cs_open` and has not been closed.
            unsafe {
                let _ = cs_close(&mut self.handle);
            }
        }
    }
}

impl Arm64Disasm {
    /// Open a Capstone 5 AArch64 disassembler (`detail = true` enables operand/register info).
    pub fn new(detail: bool) -> Result<Self> {
        let (major, _) = capstone_version();
        if major != 5 {
            return Err(PolarError::InvalidInput(format!(
                "Capstone {major}.x is unsupported; the rewriter requires Capstone 5.x"
            )));
        }
        let mut handle: csh = 0;
        // SAFETY: `cs_open` initializes `handle` on success.
        let err = unsafe { cs_open(cs_arch::CS_ARCH_ARM64, cs_mode::CS_MODE_ARM, &mut handle) };
        if err != cs_err::CS_ERR_OK {
            return Err(PolarError::InvalidInput(format!(
                "cs_open(ARM64) failed with code {}",
                err as u32
            )));
        }
        if detail {
            // SAFETY: `handle` is open and valid.
            let opt_err = unsafe {
                cs_option(
                    handle,
                    cs_opt_type::CS_OPT_DETAIL,
                    cs_opt_value::CS_OPT_ON as usize,
                )
            };
            if opt_err != cs_err::CS_ERR_OK {
                // SAFETY: close handle before returning error.
                unsafe {
                    let _ = cs_close(&mut handle);
                }
                return Err(PolarError::InvalidInput(format!(
                    "cs_option(CS_OPT_DETAIL) failed with code {}",
                    opt_err as u32
                )));
            }
        }
        // SAFETY: `handle` is open and valid.
        let insn = unsafe { cs_malloc(handle) };
        if insn.is_null() {
            // SAFETY: close handle before returning error.
            unsafe {
                let _ = cs_close(&mut handle);
            }
            return Err(PolarError::InvalidInput(
                "cs_malloc returned null (out of memory)".to_owned(),
            ));
        }
        Ok(Self {
            handle,
            insn,
            detail,
        })
    }

    /// Look up the Capstone register name for `reg_id` (static C string in Capstone).
    pub fn reg_name(&self, reg_id: u16) -> &'static str {
        if reg_id == 0 {
            return "";
        }
        // SAFETY: `self.handle` is open; `cs_reg_name` returns a static NUL-terminated string or NULL.
        let ptr = unsafe { cs_reg_name(self.handle, u32::from(reg_id)) };
        if ptr.is_null() {
            return "";
        }
        // SAFETY: Capstone register name strings are static ASCII C strings.
        unsafe { CStr::from_ptr(ptr) }.to_str().unwrap_or("")
    }

    /// Toggle Capstone detail mode (`CS_OPT_DETAIL`).
    pub fn set_detail(&mut self, enable: bool) -> Result<()> {
        if self.detail == enable {
            return Ok(());
        }
        let val = if enable {
            cs_opt_value::CS_OPT_ON as usize
        } else {
            cs_opt_value::CS_OPT_OFF as usize
        };
        // SAFETY: `self.handle` is open and valid.
        let err = unsafe { cs_option(self.handle, cs_opt_type::CS_OPT_DETAIL, val) };
        if err != cs_err::CS_ERR_OK {
            return Err(PolarError::InvalidInput(format!(
                "cs_option(CS_OPT_DETAIL={enable}) failed with code {}",
                err as u32
            )));
        }
        self.detail = enable;
        Ok(())
    }

    /// Fast zero-allocation check: disassemble a single 4-byte word at `addr` in lite mode
    /// and pass `(mnemonic, op_str)` to `f`. Returns `None` if the word does not decode.
    pub fn with_word_lite<R>(
        &mut self,
        word: u32,
        addr: u64,
        f: impl FnOnce(&str, &str) -> R,
    ) -> Option<R> {
        let bytes = word.to_le_bytes();
        let mut ptr = bytes.as_ptr();
        let mut size = bytes.len();
        let mut cur_addr = addr;
        // SAFETY: `self.handle` and `self.insn` are valid; `ptr`/`size` point to `bytes`.
        let ok =
            unsafe { cs_disasm_iter(self.handle, &mut ptr, &mut size, &mut cur_addr, self.insn) };
        if !ok {
            return None;
        }
        // SAFETY: `cs_disasm_iter` succeeded, so `self.insn` holds initialized C strings.
        let (mnem, op_str) = unsafe {
            let ins = &*self.insn;
            let m = CStr::from_ptr(ins.mnemonic.as_ptr()).to_str().unwrap_or("");
            let o = CStr::from_ptr(ins.op_str.as_ptr()).to_str().unwrap_or("");
            (m, o)
        };
        Some(f(mnem, op_str))
    }

    /// Count undecodable 4-byte words in `bytes` (which must have length divisible by 4),
    /// stopping early and returning `true` if `undecodable > limit`.
    /// Matches `nso_code._is_data_gap`'s Capstone loop with zero per-instruction heap allocation.
    pub fn exceeds_undecodable_limit(
        &mut self,
        bytes: &[u8],
        base_addr: u64,
        limit: usize,
    ) -> bool {
        let prev_detail = self.detail;
        let _ = self.set_detail(false);
        let mut undecodable = 0usize;
        let total_len = bytes.len() & !3;
        let mut pos = 0usize;
        while pos < total_len {
            let mut ptr = bytes[pos..total_len].as_ptr();
            let mut size = total_len - pos;
            let mut addr = base_addr + pos as u64;
            let mut last_addr = addr.wrapping_sub(4);
            // SAFETY: `self.handle` and `self.insn` are valid; `ptr`/`size` stay within `bytes`.
            while unsafe { cs_disasm_iter(self.handle, &mut ptr, &mut size, &mut addr, self.insn) }
            {
                // SAFETY: `cs_disasm_iter` populated `self.insn`.
                last_addr = unsafe { (*self.insn).address };
            }
            pos = (last_addr.wrapping_add(4) - base_addr) as usize;
            if pos < total_len {
                undecodable += 1;
                pos += 4;
                if undecodable > limit {
                    let _ = self.set_detail(prev_detail);
                    return true;
                }
            }
            if undecodable + (total_len - pos) / 4 <= limit {
                let _ = self.set_detail(prev_detail);
                return false;
            }
        }
        let _ = self.set_detail(prev_detail);
        undecodable > limit
    }

    /// Disassemble a single 4-byte word at `addr` into an owned `Arm64Insn` (with detail if enabled).
    pub fn disasm_word(&mut self, word: u32, addr: u64) -> Option<Arm64Insn> {
        let bytes = word.to_le_bytes();
        let mut ptr = bytes.as_ptr();
        let mut size = bytes.len();
        let mut cur_addr = addr;
        // SAFETY: `self.handle` and `self.insn` are valid.
        let ok =
            unsafe { cs_disasm_iter(self.handle, &mut ptr, &mut size, &mut cur_addr, self.insn) };
        if !ok {
            return None;
        }
        Some(self.extract_current_insn(word))
    }

    /// Disassemble all decodable instructions in `slice` starting at `base_addr`, skipping over
    /// undecodable 4-byte trap words (matches `patch_nso.disasm_fn`).
    pub fn disasm_range_skip_invalid(&mut self, slice: &[u8], base_addr: u64) -> Vec<Arm64Insn> {
        let total = slice.len() & !3;
        let mut out = Vec::with_capacity(total / 4);
        let mut pos = 0usize;
        while pos < total {
            let mut ptr = slice[pos..total].as_ptr();
            let mut size = total - pos;
            let mut addr = base_addr + pos as u64;
            // SAFETY: `self.handle` and `self.insn` are valid; `ptr`/`size` stay within `slice`.
            while unsafe { cs_disasm_iter(self.handle, &mut ptr, &mut size, &mut addr, self.insn) }
            {
                // SAFETY: `cs_disasm_iter` populated `self.insn`.
                let cur_a = unsafe { (*self.insn).address };
                let off = (cur_a - base_addr) as usize;
                let word = u32::from_le_bytes([
                    slice[off],
                    slice[off + 1],
                    slice[off + 2],
                    slice[off + 3],
                ]);
                out.push(self.extract_current_insn(word));
                pos = off + 4;
            }
            if pos < total {
                // Skip one undecodable 4-byte word.
                pos += 4;
            }
        }
        out
    }

    /// Disassemble a contiguous code slice, stopping at the first undecodable word (matches `md.disasm`).
    pub fn disasm_strict(&mut self, slice: &[u8], base_addr: u64) -> Vec<Arm64Insn> {
        let total = slice.len() & !3;
        let mut out = Vec::with_capacity(total / 4);
        let mut ptr = slice[..total].as_ptr();
        let mut size = total;
        let mut addr = base_addr;
        // SAFETY: `self.handle` and `self.insn` are valid; `ptr`/`size` stay within `slice`.
        while unsafe { cs_disasm_iter(self.handle, &mut ptr, &mut size, &mut addr, self.insn) } {
            // SAFETY: `cs_disasm_iter` populated `self.insn`.
            let cur_a = unsafe { (*self.insn).address };
            let off = (cur_a - base_addr) as usize;
            let word =
                u32::from_le_bytes([slice[off], slice[off + 1], slice[off + 2], slice[off + 3]]);
            out.push(self.extract_current_insn(word));
        }
        out
    }

    fn extract_current_insn(&self, word: u32) -> Arm64Insn {
        // SAFETY: caller guarantees `cs_disasm_iter` just succeeded on `self.insn`.
        unsafe {
            let ins = &*self.insn;
            let mnemonic = CStr::from_ptr(ins.mnemonic.as_ptr())
                .to_str()
                .unwrap_or("")
                .to_owned();
            let op_str = CStr::from_ptr(ins.op_str.as_ptr())
                .to_str()
                .unwrap_or("")
                .to_owned();
            let mut operands = Vec::new();
            let mut regs_read = Vec::new();
            let mut regs_write = Vec::new();
            let mut groups = [0u8; 8];
            let mut groups_count = 0u8;
            let mut writeback = false;
            let mut update_flags = false;

            if self.detail && !ins.detail.is_null() {
                let det = &*ins.detail;
                let gc = usize::from(det.groups_count).min(8);
                groups[..gc].copy_from_slice(&det.groups[..gc]);
                groups_count = gc as u8;

                // Also verify common group query consistency if needed.
                let _ = cs_insn_group;

                let a64 = &det.__bindgen_anon_1.arm64;
                writeback = a64.writeback;
                update_flags = a64.update_flags;
                let oc = usize::from(a64.op_count).min(8);
                operands.reserve(oc);
                for op in &a64.operands[..oc] {
                    let kind = match op.type_ {
                        arm64_op_type::ARM64_OP_REG => {
                            Arm64OpKind::Reg(op.__bindgen_anon_1.reg as u16)
                        }
                        arm64_op_type::ARM64_OP_IMM => Arm64OpKind::Imm(op.__bindgen_anon_1.imm),
                        arm64_op_type::ARM64_OP_MEM => {
                            let m = op.__bindgen_anon_1.mem;
                            Arm64OpKind::Mem(Arm64Mem {
                                base: m.base as u16,
                                index: m.index as u16,
                                disp: m.disp,
                            })
                        }
                        _ => Arm64OpKind::Other,
                    };
                    operands.push(Arm64Op {
                        kind,
                        shift: Arm64Shift {
                            is_lsl: op.shift.type_ == arm64_shifter::ARM64_SFT_LSL,
                            raw_type: op.shift.type_ as u32,
                            value: op.shift.value,
                        },
                        ext: Arm64Ext::from(op.ext),
                    });
                }

                let mut r_buf: cs_regs = [0u16; 64];
                let mut w_buf: cs_regs = [0u16; 64];
                let mut r_cnt: u8 = 0;
                let mut w_cnt: u8 = 0;
                let ra_err = cs_regs_access(
                    self.handle,
                    self.insn,
                    &mut r_buf,
                    &mut r_cnt,
                    &mut w_buf,
                    &mut w_cnt,
                );
                if ra_err == cs_err::CS_ERR_OK {
                    let rc = usize::from(r_cnt).min(64);
                    let wc = usize::from(w_cnt).min(64);
                    regs_read.extend_from_slice(&r_buf[..rc]);
                    regs_write.extend_from_slice(&w_buf[..wc]);
                }
            }

            Arm64Insn {
                address: ins.address,
                word,
                mnemonic,
                op_str,
                operands,
                regs_read,
                regs_write,
                groups,
                groups_count,
                writeback,
                update_flags,
            }
        }
    }
}

/// Safe RAII Capstone 5 ARM Thumb disassembler (`CS_ARCH_ARM | CS_MODE_THUMB`)
/// for `arm32::thumb` normalization. Uses a single reusable `cs_insn`.
pub struct ArmThumbDisasm {
    handle: csh,
    insn: *mut cs_insn,
}

// SAFETY: Each `ArmThumbDisasm` owns its own exclusive `csh` and `cs_insn` pointers.
unsafe impl Send for ArmThumbDisasm {}

impl Drop for ArmThumbDisasm {
    fn drop(&mut self) {
        // SAFETY: Both pointers were allocated by `cs_malloc` / `cs_open` in `new`.
        unsafe {
            if !self.insn.is_null() {
                cs_free(self.insn, 1);
                self.insn = std::ptr::null_mut();
            }
            if self.handle != 0 {
                cs_close(&mut self.handle);
                self.handle = 0;
            }
        }
    }
}

/// Compact decoded Thumb instruction matching Capstone's `disasm_lite`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThumbLiteInsn {
    pub address: u64,
    pub size: usize,
    pub mnemonic: String,
    pub op_str: String,
}

impl ArmThumbDisasm {
    pub fn new() -> Result<Self> {
        let mut handle: csh = 0;
        // SAFETY: Initializes a new Capstone ARM Thumb handle.
        let err = unsafe { cs_open(cs_arch::CS_ARCH_ARM, cs_mode::CS_MODE_THUMB, &mut handle) };
        if err != cs_err::CS_ERR_OK {
            return Err(PolarError::InvalidInput(format!(
                "capstone thumb cs_open failed: {err:?}"
            )));
        }
        // SAFETY: Allocates one reusable `cs_insn` for `cs_disasm_iter`.
        let insn = unsafe { cs_malloc(handle) };
        if insn.is_null() {
            // SAFETY: Close the handle we just opened.
            unsafe { cs_close(&mut handle) };
            return Err(PolarError::InvalidInput(
                "capstone thumb cs_malloc returned null".to_owned(),
            ));
        }
        Ok(Self { handle, insn })
    }

    /// Disassemble Thumb instructions sequentially from `code` starting at `start_addr`,
    /// calling `f` for each instruction until decoding stops or `f` returns `false`.
    pub fn disasm_lite_iter<F>(&mut self, code: &[u8], start_addr: u64, mut f: F)
    where
        F: FnMut(ThumbLiteInsn) -> bool,
    {
        if code.is_empty() {
            return;
        }
        let mut ptr = code.as_ptr();
        let mut size = code.len();
        let mut addr = start_addr;
        // SAFETY: `self.handle` and `self.insn` are valid; `ptr`/`size` advance inside `code`.
        unsafe {
            while cs_disasm_iter(self.handle, &mut ptr, &mut size, &mut addr, self.insn) {
                let ins = &*self.insn;
                let mnem = CStr::from_ptr(ins.mnemonic.as_ptr())
                    .to_string_lossy()
                    .into_owned();
                let op_str = CStr::from_ptr(ins.op_str.as_ptr())
                    .to_string_lossy()
                    .into_owned();
                let keep = f(ThumbLiteInsn {
                    address: ins.address,
                    size: usize::from(ins.size),
                    mnemonic: mnem,
                    op_str,
                });
                if !keep {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disasm_basic_arm64_and_regs_access() {
        assert_eq!(capstone_version().0, 5);
        let mut md = Arm64Disasm::new(true)
            .ok()
            .unwrap_or_else(|| unreachable!());
        // mov x0, x18 (0xAA1203E0)
        let ins = md
            .disasm_word(0xAA12_03E0, 0x1000)
            .unwrap_or_else(|| unreachable!());
        assert_eq!(ins.mnemonic, "mov");
        assert_eq!(ins.op_str, "x0, x18");
        assert_eq!(ins.operands.len(), 2);
        let reads: Vec<&str> = ins.regs_read.iter().map(|&r| md.reg_name(r)).collect();
        let writes: Vec<&str> = ins.regs_write.iter().map(|&r| md.reg_name(r)).collect();
        assert!(reads.contains(&"x18"), "reads={reads:?}");
        assert!(writes.contains(&"x0"), "writes={writes:?}");
    }
}
