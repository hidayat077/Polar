// SPDX-License-Identifier: MIT
//! Maxwell (SM50/SM53) and Ampere (SM86 / NVN2) instruction decoders and CFG walkers.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used)]

pub mod ampere;
pub mod cfg;
pub mod inst_decoders;
pub mod maxwell;
pub mod reg;
pub mod table;

use polar_xlate_ir::{GpuAccessor, XlateResult};

pub use ampere::{ampere_target, decode_ampere, is_ampere_jump_call, AMPERE_INST_SIZE};
pub use cfg::{
    DecodeStageInfo, DecodedBlock, DecodedBlockId, DecodedFunction, DecodedProgram, FunctionType,
    PushOpId, PushOpInfo, SyncLocalId, SyncTarget,
};
pub use maxwell::{decode_maxwell, is_pop_branch};
pub use reg::{
    register_consts, Ccc, InstAld, InstAst, InstBrx, InstConditional, InstImnmxI, InstIpa, InstLdc,
    InstS2r, InstShlI, Register, RegisterType, SReg,
};
pub use table::{
    ampere_opcodes, AmpereEmitter, AmpereOp, AmpereTable, EmitterKind, InstName, InstOp, InstProps,
    InstTable, MaxwellEmitter,
};

/// Guest NVIDIA shader instruction set architecture supported by the decoders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ShaderArchitecture {
    /// Switch 1 Maxwell (64-bit instruction words, 0x50-byte SPH).
    Maxwell,
    /// Switch 2 Ampere SM86 / NVN2 (128-bit instruction words, 0x80-byte SPH).
    AmpereSm86,
}

/// Decode a guest shader program into basic blocks and functions for the chosen architecture.
pub fn decode(
    arch: ShaderArchitecture,
    stage_info: &mut DecodeStageInfo,
    gpu_accessor: &mut dyn GpuAccessor,
    start_address: u64,
) -> XlateResult<DecodedProgram> {
    match arch {
        ShaderArchitecture::Maxwell => decode_maxwell(stage_info, gpu_accessor, start_address),
        ShaderArchitecture::AmpereSm86 => decode_ampere(stage_info, gpu_accessor, start_address),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use polar_xlate_ir::{
        FeatureFlags, PolarAccessor, ShaderHeader, ShaderStage, XlateJob, AMPERE_HEADER_SIZE,
        MAXWELL_HEADER_SIZE,
    };

    /// Build a Maxwell code buffer from 64-bit instruction words, automatically inserting
    /// a zero scheduling word at every 32-byte (`addr & 0x1f == 0`) slot.
    fn encode_maxwell_stream(words: &[(u64, u64)]) -> Vec<u8> {
        let max_addr = words.iter().map(|&(a, _)| a).max().unwrap_or(0);
        let len = (max_addr as usize) + 8;
        let mut buf = vec![0u8; len];
        for &(addr, word) in words {
            buf[addr as usize..(addr as usize) + 8].copy_from_slice(&word.to_le_bytes());
        }
        buf
    }

    fn encode_ampere_stream(insts: &[(u64, u64)]) -> Vec<u8> {
        let mut buf = Vec::with_capacity(insts.len() * 16);
        for &(lo, hi) in insts {
            buf.extend_from_slice(&lo.to_le_bytes());
            buf.extend_from_slice(&hi.to_le_bytes());
        }
        buf
    }

    /// Encode Maxwell `NOP` (`0101000010110...`).
    const fn mx_nop() -> u64 {
        0b0_1010_0001_0110_u64 << (64 - 13)
    }

    /// Encode Maxwell `EXIT` (`111000110000...`, pred=PT=7, ccc=T=15).
    const fn mx_exit(pred: u64, ccc: u64) -> u64 {
        (0b1110_0011_0000u64 << (64 - 12)) | (pred << 16) | (ccc & 0x1f)
    }

    /// Encode Maxwell `BRA` (`111000100100...`) with 24-bit signed relative offset in bytes.
    const fn mx_bra(rel_bytes: i32, pred: u64, ccc: u64) -> u64 {
        let imm24 = ((rel_bytes as u32) & 0x00ff_ffff) as u64;
        (0b1110_0010_0100u64 << (64 - 12)) | (imm24 << 20) | (pred << 16) | (ccc & 0x1f)
    }

    /// Encode Maxwell `CAL` (`111000100110...`) with 24-bit signed relative offset in bytes.
    const fn mx_cal(rel_bytes: i32) -> u64 {
        let imm24 = ((rel_bytes as u32) & 0x00ff_ffff) as u64;
        (0b1110_0010_0110u64 << (64 - 12)) | (imm24 << 20)
    }

    /// Encode Maxwell `RET` (`111000110010...`, pred=PT).
    const fn mx_ret() -> u64 {
        (0b1110_0011_0010u64 << (64 - 12)) | (7u64 << 16)
    }

    /// Encode Maxwell `SSY` (`111000101001...`) with 24-bit signed relative offset.
    const fn mx_ssy(rel_bytes: i32) -> u64 {
        let imm24 = ((rel_bytes as u32) & 0x00ff_ffff) as u64;
        (0b1110_0010_1001u64 << (64 - 12)) | (imm24 << 20)
    }

    /// Encode Maxwell `SYNC` (`1111000011111...`, pred=PT).
    const fn mx_sync() -> u64 {
        (0b1_1110_0001_1111_u64 << (64 - 13)) | (7u64 << 16)
    }

    /// Encode Maxwell `S2R` (`1111000011001...`) reading `sreg` into `rd`.
    const fn mx_s2r(rd: u64, sreg: SReg) -> u64 {
        (0b1_1110_0001_1001_u64 << (64 - 13)) | ((sreg as u64) << 20) | (rd & 0xff)
    }

    /// Encode Maxwell `IMNMX.I` (`0011100x00100...`) unsigned with `src_pred = PT`.
    const fn mx_imnmx_i(rd: u64, ra: u64, upper_bound: u32) -> u64 {
        let low19 = (upper_bound as u64) & 0x7_ffff;
        let bit19 = ((upper_bound as u64) >> 19) & 1;
        (0b0_0111_0000_0100_u64 << (64 - 13))
            | (bit19 << 56)
            | (7u64 << 39) // SrcPred = PT
            | (low19 << 20)
            | ((ra & 0xff) << 8)
            | (rd & 0xff)
    }

    /// Encode Maxwell `SHL.I` (`0011100x01001...`).
    const fn mx_shl_i(rd: u64, ra: u64, shift: u32) -> u64 {
        let low19 = (shift as u64) & 0x7_ffff;
        (0b0_0111_0000_1001_u64 << (64 - 13)) | (low19 << 20) | ((ra & 0xff) << 8) | (rd & 0xff)
    }

    /// Encode Maxwell `LDC` (`1110111110010...`) from `c[slot][ra + offset]`.
    const fn mx_ldc(rd: u64, ra: u64, slot: u64, offset: u64) -> u64 {
        (0b1_1101_1111_0010_u64 << (64 - 13))
            | ((slot & 0x1f) << 36)
            | ((offset & 0xffff) << 20)
            | ((ra & 0xff) << 8)
            | (rd & 0xff)
    }

    /// Encode Maxwell `BRX` (`111000100101...`, pred=PT, ccc=T).
    const fn mx_brx(ra: u64, rel_bytes: i32) -> u64 {
        let imm24 = ((rel_bytes as u32) & 0x00ff_ffff) as u64;
        (0b1110_0010_0101u64 << (64 - 12))
            | (imm24 << 20)
            | (7u64 << 16)
            | ((ra & 0xff) << 8)
            | (Ccc::T as u64)
    }

    /// Encode an Ampere 128-bit instruction with optional branch word offset (bits 34..82)
    /// and condition predicate (bits 87..91).
    fn amp_inst(
        opcode: i32,
        pred: u32,
        rd: u32,
        ra: u32,
        branch_bytes: i64,
        cond_pred: u32,
    ) -> (u64, u64) {
        let mut v: u128 = (opcode as u128) & 0xfff;
        v |= ((pred as u128) & 0x7) << 12;
        v |= ((rd as u128) & 0xff) << 16;
        v |= ((ra as u128) & 0xff) << 24;
        if branch_bytes != 0 {
            let words = (branch_bytes / 4) as u64;
            let mask48 = (1u128 << 48) - 1;
            v |= ((words as u128) & mask48) << 34;
        }
        v |= ((cond_pred as u128) & 0x7) << 87;
        (v as u64, (v >> 64) as u64)
    }

    /// Encode Ampere `LDC Rd, c[bank][Ra + offset]` (or `ULDC 0xabb` when `uniform == true`).
    fn amp_ldc(uniform: bool, rd: u32, bank: u32, offset: i32) -> (u64, u64) {
        let op = if uniform { 0xabb } else { ampere_opcodes::LDC };
        let mut v: u128 = (op as u128) & 0xfff;
        v |= 7u128 << 12; // PT
        v |= ((rd as u128) & 0xff) << 16;
        v |= ((offset as u32 as u128) & 0xffff) << 38;
        v |= ((bank as u128) & 0x1f) << 54;
        (v as u64, (v >> 64) as u64)
    }

    #[test]
    fn maxwell_inst_table_and_cal_fallthrough_and_ssy_sync() {
        // 0x08: SSY 0x38 (rel = 0x38 - 0x08 - 8 = 0x28)
        // 0x10: CAL 0x48 (rel = 0x48 - 0x10 - 8 = 0x30)  <- must keep fall-through to 0x18!
        // 0x18: BRA @P0 0x38 (rel = 0x38 - 0x18 - 8 = 0x18)
        // 0x28: SYNC (addr 0x20 is scheduling word)
        // 0x30: EXIT (unreachable via SYNC, reachable only if SYNC falls through - it doesn't)
        // 0x38: EXIT (SSY/BRA target)
        // 0x48: RET (callee at 0x48, addr 0x40 is scheduling word)
        let code = encode_maxwell_stream(&[
            (0x08, mx_ssy(0x28)),
            (0x10, mx_cal(0x30)),
            (0x18, mx_bra(0x18, 0, Ccc::T as u64)),
            (0x28, mx_sync()),
            (0x38, mx_exit(7, Ccc::T as u64)),
            (0x48, mx_ret()),
        ]);

        let job = XlateJob::default();
        let mut acc = PolarAccessor::new(&code, &job, None, None);
        let mut stage = DecodeStageInfo::new(ShaderStage::Fragment);
        let prog = match decode(ShaderArchitecture::Maxwell, &mut stage, &mut acc, 0) {
            Ok(p) => p,
            Err(e) => panic!("decode should succeed: {e}"),
        };

        // 2 functions: main at 0x00 and callee at 0x48.
        assert_eq!(prog.functions().len(), 2);
        let callee = prog.get_function_by_address(0x48);
        assert!(callee.is_some());
        assert!(callee.is_some_and(|f| f.callers().contains(&0)));

        // Main entry block ends at CAL (0x10..0x18) and MUST fall through to 0x18 (Mario Kart World fix).
        let main = prog.main_function();
        let entry = main.iter_blocks().next();
        assert!(entry.is_some());
        let entry = entry.unwrap_or_else(|| unreachable!());
        assert_eq!(entry.last_op().name, InstName::Cal);
        assert!(entry.has_next());
        assert_eq!(entry.successors.len(), 1);
        assert_eq!(main.block(entry.successors[0]).address, 0x18);

        // SYNC block at 0x28 must have resolved its SSY target to 0x38.
        let sync_blk = main
            .iter_blocks()
            .find(|b| b.last_op().name == InstName::Sync);
        assert!(sync_blk.is_some());
        let sync_blk = sync_blk.unwrap_or_else(|| unreachable!());
        assert_eq!(sync_blk.sync_targets.len(), 1);
        assert_eq!(sync_blk.sync_targets[0].0, 0x08);
        assert_eq!(sync_blk.successors.len(), 1);
        assert_eq!(main.block(sync_blk.successors[0]).address, 0x38);
    }

    #[test]
    fn maxwell_brx_jump_table_and_direct_cbe_nx045() {
        // TessellationControl shader:
        // 0x08: S2R R2, DirectCbeWriteAddressLow  (triggers NX-045 DirectCbe + output_words)
        // 0x10: IMNMX.U32 R1, R1, 1, PT           (upper bound = 1 -> 2 cases)
        // 0x18: SHL R1, R1, 2
        // 0x28: LDC R1, c[1][R1 + 0x10]
        // 0x30: BRX R1 + 0                        (base = 0x38)
        // 0x38: EXIT                              (case 0: c1[0x10] = 0 -> 0x38)
        // 0x48: EXIT                              (case 1: c1[0x14] = 0x10 -> 0x48)
        let code = encode_maxwell_stream(&[
            (0x08, mx_s2r(2, SReg::DirectCbeWriteAddressLow)),
            (0x10, mx_imnmx_i(1, 1, 1)),
            (0x18, mx_shl_i(1, 1, 2)),
            (0x28, mx_ldc(1, 1, 1, 0x10)),
            (0x30, mx_brx(1, 0)),
            (0x38, mx_exit(7, Ccc::T as u64)),
            (0x48, mx_exit(7, Ccc::T as u64)),
        ]);

        let mut c1 = vec![0u8; 0x20];
        c1[0x10..0x14].copy_from_slice(&0u32.to_le_bytes());
        c1[0x14..0x18].copy_from_slice(&0x10u32.to_le_bytes());

        let job = XlateJob {
            c1,
            ..Default::default()
        };
        let mut acc = PolarAccessor::new(&code, &job, None, None);
        // Output word 0x80 => generic user attribute 0; 0x90 => generic user attribute 1.
        let mut stage =
            DecodeStageInfo::with_output_words(ShaderStage::TessellationControl, vec![0x80, 0x90]);

        let prog = match decode(ShaderArchitecture::Maxwell, &mut stage, &mut acc, 0) {
            Ok(p) => p,
            Err(e) => panic!("decode should succeed: {e}"),
        };

        // NX-045 verification.
        assert!(prog.used_features.contains(FeatureFlags::DIRECT_CBE));
        assert_eq!(prog.attribute_usage.used_output_attributes, 0b11);
        assert_eq!(prog.cb1_data_size, 0x18);

        // BRX block must have both jump table targets (0x38 and 0x48).
        let main = prog.main_function();
        let brx_blk = main
            .iter_blocks()
            .find(|b| b.last_op().name == InstName::Brx)
            .unwrap_or_else(|| unreachable!());
        let succ_addrs: Vec<u64> = brx_blk
            .successors
            .iter()
            .map(|&id| main.block(id).address)
            .collect();
        assert_eq!(succ_addrs, vec![0x38, 0x48]);
    }

    #[test]
    fn maxwell_block_split_moves_predecessors_including_self_loop() {
        // 0x00 is the scheduling word; first op is at 0x08, second at 0x10.
        // 0x08: NOP
        // 0x10: BRA @P0 0x00 (rel = 0x00 - 0x10 - 8 = -0x18 -> self-loop to block 0x00)
        // 0x18: BRA PT 0x10  (rel = 0x10 - 0x18 - 8 = -0x10 -> splits block 0x00..0x18 at 0x10!)
        let code = encode_maxwell_stream(&[
            (0x08, mx_nop()),
            (0x10, mx_bra(-0x18, 0, Ccc::T as u64)),
            (0x18, mx_bra(-0x10, 7, Ccc::T as u64)),
        ]);

        let job = XlateJob::default();
        let mut acc = PolarAccessor::new(&code, &job, None, None);
        let mut stage = DecodeStageInfo::new(ShaderStage::Compute);
        let prog = match decode(ShaderArchitecture::Maxwell, &mut stage, &mut acc, 0) {
            Ok(p) => p,
            Err(e) => panic!("decode should succeed: {e}"),
        };

        let main = prog.main_function();
        let b0 = main.iter_blocks().find(|b| b.address == 0x00);
        let b1 = main.iter_blocks().find(|b| b.address == 0x10);
        assert!(b0.is_some() && b1.is_some());
        let b0 = b0.unwrap_or_else(|| unreachable!());
        let b1 = b1.unwrap_or_else(|| unreachable!());
        // After splitting at 0x10, b0's successor is b1, and b0's self-loop predecessor moved to b1!
        assert_eq!(b0.successors, vec![b1.id]);
        assert!(b0.predecessors.contains(&b1.id));
        assert!(!b0.predecessors.contains(&b0.id));
    }

    #[test]
    fn ampere_non_returning_call_reclassified_and_brx_c1_bounds() {
        // Ampere 128-bit stream:
        // 0x00: LDC R4, c[1][R0 + 0x00]
        // 0x10: BRX R4 + 0               (next = 0x20; c1 table: [0x00 (->0x20), -0x20 (->0x00 skip), 0x20 (->0x40), 0x1000 (OOB stop)])
        // 0x20: CALL 0x30                (target 0x30 has EXIT, no RET -> reclassified as jump!)
        // 0x30: EXIT                     (pred=PT, cond=PT)
        // 0x40: CALL 0x50                (target 0x50 has RET -> real function!)
        // 0x50: RET
        let code = encode_ampere_stream(&[
            amp_ldc(false, 4, 1, 0),
            amp_inst(ampere_opcodes::BRX, 7, 0, 4, 0, 7),
            amp_inst(ampere_opcodes::CALL, 7, 0, 0, 0, 7), // next=0x30 + 0 = 0x30
            amp_inst(ampere_opcodes::EXIT, 7, 0, 0, 0, 7),
            amp_inst(ampere_opcodes::CALL, 7, 0, 0, 0, 7), // next=0x50 + 0 = 0x50
            amp_inst(ampere_opcodes::RET, 7, 0, 0, 0, 7),
        ]);

        let mut c1 = Vec::new();
        c1.extend_from_slice(&0i32.to_le_bytes()); // 0x20 + 0 = 0x20 (valid target)
        c1.extend_from_slice(&(-0x20i32).to_le_bytes()); // 0x20 - 0x20 = 0x00 (padding, skipped!)
        c1.extend_from_slice(&0x20i32.to_le_bytes()); // 0x20 + 0x20 = 0x40 (valid target)
        c1.extend_from_slice(&0x1000i32.to_le_bytes()); // OOB -> ends table cleanly

        let job = XlateJob {
            c1,
            ..Default::default()
        };
        let mut acc = PolarAccessor::new(&code, &job, None, None);
        let mut stage = DecodeStageInfo::new(ShaderStage::Fragment);

        let prog = match decode(ShaderArchitecture::AmpereSm86, &mut stage, &mut acc, 0) {
            Ok(p) => p,
            Err(e) => panic!("ampere decode should succeed: {e}"),
        };

        // 0x30 had no RET so it was reclassified as a jump; only main (0x00) and 0x50 remain functions.
        assert_eq!(prog.functions().len(), 2);
        assert!(prog.get_function_by_address(0x30).is_none());
        assert!(prog.get_function_by_address(0x50).is_some());

        // BRX at 0x10 resolved exactly 0x20 and 0x40 (skipped 0x00 and stopped at OOB 0x1000).
        let main = prog.main_function();
        let brx_blk = main
            .iter_blocks()
            .find(|b| b.last_op().name == InstName::Brx)
            .unwrap_or_else(|| unreachable!());
        let succ_addrs: Vec<u64> = brx_blk
            .successors
            .iter()
            .map(|&id| main.block(id).address)
            .collect();
        assert_eq!(succ_addrs, vec![0x20, 0x40]);

        // CALL at 0x20 is recognized as a jump-call; CALL at 0x40 is a real call.
        let call_jump = main
            .iter_blocks()
            .find(|b| b.address == 0x20)
            .unwrap_or_else(|| unreachable!())
            .last_op();
        let call_real = main
            .iter_blocks()
            .find(|b| b.address == 0x40)
            .unwrap_or_else(|| unreachable!())
            .last_op();
        assert!(is_ampere_jump_call(&prog, call_jump));
        assert!(!is_ampere_jump_call(&prog, call_real));
    }

    #[test]
    fn ampere_table_metadata_parity() {
        // 0x9ab is overwritten by RegisterAmpereMemory to Membar (writesRd: false).
        let op = AmpereTable::get_op(0, 0x9ab, 0);
        assert_eq!(op.name, InstName::Membar);
        assert!(!AmpereTable::writes_rd(0x9ab));
        assert!(!AmpereTable::has_uniform_guard(0x9ab));

        // 0x923 stays MIT Isberd (writesRd: true).
        let isberd = AmpereTable::get_op(0, 0x923, 0);
        assert_eq!(isberd.name, InstName::Isberd);
        assert!(AmpereTable::writes_rd(0x923));

        // 0xabb (ULDC) is uniform-guarded and reads a constant bank.
        assert!(AmpereTable::has_uniform_guard(0xabb));
        assert!(AmpereTable::reads_constant_bank(AmpereOp::new(0xabb, 0)));

        // Unknown opcode defaults writes_rd to true and decodes to Invalid/Unsupported.
        assert!(AmpereTable::writes_rd(0xfff));
        assert_eq!(AmpereTable::get_op(0, 0xfff, 0).name, InstName::Invalid);
    }

    fn parse_hex_bytes(hex: &str) -> Vec<u8> {
        let bytes = hex.as_bytes();
        let mut out = Vec::with_capacity(bytes.len() / 2);
        let mut i = 0;
        while i + 1 < bytes.len() {
            let hi = (bytes[i] as char).to_digit(16).unwrap_or(0) as u8;
            let lo = (bytes[i + 1] as char).to_digit(16).unwrap_or(0) as u8;
            out.push((hi << 4) | lo);
            i += 2;
        }
        out
    }

    /// Stage 7.2 differential gate: verifies 0-diff parity against C# `Decoder.Decode` /
    /// `Decoder.DecodeAmpere` on 100% of the Layer B corpus (487 Maxwell + 220 Ampere SM86)
    /// for `(addr, InstName, raw_lo, raw_hi)`, CFG blocks, edges, sync targets, and usage metadata.
    /// Automatically skipped in CI when `/mnt/hdd/polar-xlate-corpus/layer_b/decode_truth.txt` is absent.
    #[test]
    fn layer_b_corpus_differential_decode_parity_when_present() {
        use std::fmt::Write as _;
        use std::io::{BufRead, BufReader};

        let corpus = std::path::Path::new("/mnt/hdd/polar-xlate-corpus/layer_b");
        let truth_path = corpus.join("decode_truth.txt");
        if !truth_path.exists() {
            return;
        }

        let file = match std::fs::File::open(&truth_path) {
            Ok(f) => f,
            Err(e) => panic!("failed to open {}: {e}", truth_path.display()),
        };
        let mut reader = BufReader::new(file);
        let mut line = String::new();

        let mut verified_maxwell = 0usize;
        let mut verified_ampere = 0usize;
        let mut total_insts = 0usize;
        let mut total_blocks = 0usize;

        loop {
            line.clear();
            let n = match reader.read_line(&mut line) {
                Ok(n) => n,
                Err(e) => panic!("read error: {e}"),
            };
            if n == 0 {
                break;
            }
            let header_line = line.trim_end_matches(['\r', '\n']).to_owned();
            if !header_line.starts_with("SHADER\t") {
                continue;
            }

            let cols: Vec<&str> = header_line.split('\t').collect();
            assert!(cols.len() == 10, "malformed SHADER line: {header_line}");
            let key = cols[1].to_owned();
            let arch_str = cols[2].to_owned();
            let stage_str = cols[3].to_owned();
            let c1_hex = cols[4].to_owned();

            let mut expected_lines: Vec<String> = vec![header_line];
            loop {
                line.clear();
                let m = match reader.read_line(&mut line) {
                    Ok(m) => m,
                    Err(e) => panic!("read error for {key}: {e}"),
                };
                assert!(m > 0, "unexpected EOF inside shader {key}");
                let trimmed = line.trim_end_matches(['\r', '\n']);
                if trimmed == "END" {
                    break;
                }
                expected_lines.push(trimmed.to_owned());
            }

            let code_path = corpus.join("code").join(format!("{key}.bin"));
            let code = match std::fs::read(&code_path) {
                Ok(b) => b,
                Err(e) => panic!("failed to read {}: {e}", code_path.display()),
            };

            let is_ampere = arch_str == "sm86";
            let is_compute = stage_str == "cs";
            let (stage, start_addr, output_words) = if is_compute {
                (ShaderStage::Compute, 0u64, Vec::new())
            } else {
                match ShaderHeader::parse_bytes(&code, is_ampere) {
                    Ok(h) => {
                        let start = if is_ampere {
                            AMPERE_HEADER_SIZE as u64
                        } else {
                            MAXWELL_HEADER_SIZE as u64
                        };
                        (h.stage, start, h.output_words.unwrap_or_default())
                    }
                    Err(e) => panic!("SPH parse failed for {key}: {e}"),
                }
            };

            let job = XlateJob {
                c1: parse_hex_bytes(&c1_hex),
                ..Default::default()
            };
            let mut acc = PolarAccessor::new(&code, &job, None, None);
            let mut stage_info = DecodeStageInfo::with_output_words(stage, output_words);
            let arch = if is_ampere {
                ShaderArchitecture::AmpereSm86
            } else {
                ShaderArchitecture::Maxwell
            };

            let prog = match decode(arch, &mut stage_info, &mut acc, start_addr) {
                Ok(p) => p,
                Err(e) => panic!("Rust decode failed for {key} ({arch_str}/{stage_str}): {e}"),
            };

            let mut actual_lines: Vec<String> = Vec::with_capacity(expected_lines.len());
            actual_lines.push(format!(
                "SHADER\t{key}\t{arch_str}\t{stage_str}\t{c1_hex}\t{:x}\t{:x}\t{}\t{:x}\t{:x}",
                prog.used_features.bits(),
                prog.clip_distances_written,
                prog.cb1_data_size,
                prog.attribute_usage.used_input_attributes as u32,
                prog.attribute_usage.used_output_attributes as u32,
            ));

            for func in prog.functions() {
                actual_lines.push(format!(
                    "FUNC\t{:x}\t{}",
                    func.address,
                    func.ordered_blocks().len()
                ));
                for blk in func.iter_blocks() {
                    total_blocks += 1;
                    let mut preds = String::new();
                    for (i, &pid) in blk.predecessors.iter().enumerate() {
                        if i > 0 {
                            preds.push(',');
                        }
                        let _ = write!(preds, "{:x}", func.block(pid).address);
                    }
                    let mut succs = String::new();
                    for (i, &sid) in blk.successors.iter().enumerate() {
                        if i > 0 {
                            succs.push(',');
                        }
                        let _ = write!(succs, "{:x}", func.block(sid).address);
                    }
                    let mut syncs = String::new();
                    for (i, &(push_addr, st)) in blk.sync_targets.iter().enumerate() {
                        if i > 0 {
                            syncs.push(',');
                        }
                        let _ = write!(syncs, "{push_addr:x}:{}", st.push_op_id);
                    }
                    actual_lines.push(format!(
                        "BLK\t{:x}\t{:x}\t[{preds}]\t[{succs}]\t[{syncs}]\t{}",
                        blk.address,
                        blk.end_address,
                        blk.opcodes.len()
                    ));
                    for op in &blk.opcodes {
                        total_insts += 1;
                        actual_lines.push(format!(
                            "OP\t{:x}\t{:?}\t{:016x}\t{:016x}",
                            op.address, op.name, op.raw_opcode, op.raw_opcode_hi
                        ));
                    }
                }
            }

            if actual_lines != expected_lines {
                let first_diff = actual_lines
                    .iter()
                    .zip(expected_lines.iter())
                    .enumerate()
                    .find(|(_, (a, e))| a != e);
                match first_diff {
                    Some((idx, (a, e))) => panic!(
                        "differential decode mismatch on {key} ({arch_str}/{stage_str}) at line {idx}:\n  expected (C#): {e}\n  actual (Rust): {a}"
                    ),
                    None => panic!(
                        "differential decode length mismatch on {key} ({arch_str}/{stage_str}): expected {} lines, got {}",
                        expected_lines.len(),
                        actual_lines.len()
                    ),
                }
            }

            if is_ampere {
                verified_ampere += 1;
            } else {
                verified_maxwell += 1;
            }
        }

        assert_eq!(verified_maxwell, 487, "expected 487 Maxwell shaders");
        assert_eq!(verified_ampere, 220, "expected 220 Ampere SM86 shaders");
        eprintln!(
            "Stage 7.2 differential gate PASSED: 707/707 shaders (487 Maxwell + 220 Ampere SM86), {total_blocks} blocks, {total_insts} instructions, 0 diffs!"
        );
    }
}
