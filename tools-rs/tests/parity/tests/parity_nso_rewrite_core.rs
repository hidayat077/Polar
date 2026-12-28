//! Phase 5 WU-5A parity tests: 0-byte-diff verification of `polar-nso-rewrite`
//! (`accel`, `exefs_patch`, `loader_census`, `match_ir`, `jump_solver`, `patch_nso`)
//! against the Python/C reference tools in `dm/tools/`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use polar_core::{CancelToken, EnvOverlay, LogSink, EXIT_INTERRUPTED};
use polar_nso_rewrite::asm::{self, NOP};
use polar_nso_rewrite::capstone::Arm64Disasm;
use polar_nso_rewrite::exefs_patch;
use polar_nso_rewrite::jump_solver;
use polar_nso_rewrite::match_ir::MatchImage;
use polar_nso_rewrite::patch_nso::{rewrite_file, NoopHooks, RewriteConfig, RewriteTarget};
use tempfile::TempDir;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("repo root")
        .to_path_buf()
}

fn polar_tool_bin() -> PathBuf {
    polar_parity::resolve_polar_tool_bin().expect("polar-tool binary")
}

fn python_has_capstone5() -> bool {
    Command::new("python3")
        .args([
            "-c",
            "import capstone; assert capstone.cs_version()[0] == 5",
        ])
        .status()
        .is_ok_and(|s| s.success())
}

fn pack_u32(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn put_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn put_i32(buf: &mut [u8], off: usize, v: i32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn put_u64(buf: &mut [u8], off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

fn put_i64(buf: &mut [u8], off: usize, v: i64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

fn make_nso(text: &[u8], ro: &[u8], data: &[u8], bid_hex: &str) -> Vec<u8> {
    let text_sz = text.len();
    let ro_off = (text_sz + 0xFFF) & !0xFFF;
    let data_off = (ro_off + ro.len() + 0xFFF) & !0xFFF;
    let mut hdr = vec![0u8; 0x100];
    hdr[0..4].copy_from_slice(b"NSO0");
    let t_fo = 0x100u32;
    let r_fo = t_fo + text_sz as u32;
    let d_fo = r_fo + ro.len() as u32;
    put_u32(&mut hdr, 0x10, t_fo);
    put_u32(&mut hdr, 0x14, 0);
    put_u32(&mut hdr, 0x18, text_sz as u32);
    put_u32(&mut hdr, 0x20, r_fo);
    put_u32(&mut hdr, 0x24, ro_off as u32);
    put_u32(&mut hdr, 0x28, ro.len() as u32);
    put_u32(&mut hdr, 0x30, d_fo);
    put_u32(&mut hdr, 0x34, data_off as u32);
    put_u32(&mut hdr, 0x38, data.len() as u32);
    put_u32(&mut hdr, 0x60, text_sz as u32);
    put_u32(&mut hdr, 0x64, ro.len() as u32);
    put_u32(&mut hdr, 0x68, data.len() as u32);
    for i in 0..(bid_hex.len() / 2) {
        hdr[0x40 + i] = u8::from_str_radix(&bid_hex[2 * i..2 * i + 2], 16).unwrap();
    }
    let mut out = hdr;
    out.extend_from_slice(text);
    out.extend_from_slice(ro);
    out.extend_from_slice(data);
    out
}

/// Build an uncompressed NSO0 with MOD0, `.eh_frame_hdr` + FDEs, and empty `.dynamic`.
fn make_fde_nso(
    functions: &BTreeMap<usize, Vec<u32>>,
    ro_extra: &[(usize, Vec<u8>)],
    data_bytes: &[u8],
    bid_hex: &str,
) -> Vec<u8> {
    let text_sz = 0x2000usize;
    let ro_off = 0x2000usize;
    let ro_sz = 0x2000usize;
    let mut text = vec![0u8; text_sz];
    put_u32(&mut text, 0, 0x1400_0002); // b +8
    put_u32(&mut text, 4, ro_off as u32); // MOD0 at ro_off
    for (&start, words) in functions {
        for (i, &w) in words.iter().enumerate() {
            put_u32(&mut text, start + 4 * i, w);
        }
    }

    let mut ro = vec![0u8; ro_sz];
    // MOD0 at ro+0 (image offset ro_off)
    ro[0..4].copy_from_slice(b"MOD0");
    put_i32(&mut ro, 4, 0x20); // dynamic at ro_off + 0x20
    let eh_hdr_rel = 0x1000i32; // ro_off + 0x1000
    let eh_end_rel = eh_hdr_rel + 12 + (functions.len() as i32) * 8;
    put_i32(&mut ro, 16, eh_hdr_rel);
    put_i32(&mut ro, 20, eh_end_rel);
    // Minimal .dynamic at ro+0x20
    put_i64(&mut ro, 0x20, 6);
    put_u64(&mut ro, 0x28, (ro_off + 0x60) as u64);
    put_i64(&mut ro, 0x30, 5);
    put_u64(&mut ro, 0x38, (ro_off + 0x60) as u64);

    // .eh_frame_hdr at ro+0x1000 (image offset ro_off + 0x1000)
    let ehs = 0x1000usize;
    let cie = 0x1200usize;
    ro[ehs..ehs + 4].copy_from_slice(&[1, 0x1B, 3, 0x3B]);
    put_i32(&mut ro, ehs + 4, (cie as i32) - ((ehs + 4) as i32));
    put_u32(&mut ro, ehs + 8, functions.len() as u32);
    // zR CIE at ro+0x1200
    put_u32(&mut ro, cie, 16);
    put_u32(&mut ro, cie + 4, 0);
    ro[cie + 8..cie + 17].copy_from_slice(b"\x01zR\0\x04\x78\x1e\x01\x1b");
    for (i, (&start, words)) in functions.iter().enumerate() {
        let fde = 0x1240 + i * 24;
        let ehs_img = (ro_off + ehs) as i32;
        let fde_img = (ro_off + fde) as i32;
        put_i32(&mut ro, ehs + 12 + i * 8, (start as i32) - ehs_img);
        put_i32(&mut ro, ehs + 16 + i * 8, fde_img - ehs_img);
        put_u32(&mut ro, fde, 16);
        put_u32(&mut ro, fde + 4, (fde + 4 - cie) as u32);
        put_i32(&mut ro, fde + 8, (start as i32) - (fde_img + 8));
        put_u32(&mut ro, fde + 12, (words.len() * 4) as u32);
    }

    for (rel_off, bytes) in ro_extra {
        ro[*rel_off..*rel_off + bytes.len()].copy_from_slice(bytes);
    }

    let mut data = vec![0u8; 0x1000.max(data_bytes.len())];
    data[..data_bytes.len()].copy_from_slice(data_bytes);
    make_nso(&text, &ro, &data, bid_hex)
}

fn assert_dir_files_identical(py_dir: &Path, rs_dir: &Path, module: &str, exts: &[&str]) {
    for ext in exts {
        let fname = format!("{module}.{ext}");
        let py_p = py_dir.join(&fname);
        let rs_p = rs_dir.join(&fname);
        assert_eq!(
            py_p.exists(),
            rs_p.exists(),
            "existence mismatch for {fname}: py={} rs={}",
            py_p.exists(),
            rs_p.exists()
        );
        if py_p.exists() {
            let py_b = fs::read(&py_p).unwrap();
            let rs_b = fs::read(&rs_p).unwrap();
            if py_b != rs_b {
                if ext.ends_with("tsv") {
                    panic!(
                        "TSV mismatch in {fname}:\n--- PYTHON ---\n{}\n--- RUST ---\n{}",
                        String::from_utf8_lossy(&py_b),
                        String::from_utf8_lossy(&rs_b)
                    );
                } else {
                    let first_diff = py_b
                        .iter()
                        .zip(rs_b.iter())
                        .position(|(a, b)| a != b)
                        .unwrap_or_else(|| py_b.len().min(rs_b.len()));
                    panic!(
                        "binary mismatch in {fname}: py_len={} rs_len={} first_diff={first_diff:#x} (py={:?} rs={:?})",
                        py_b.len(),
                        rs_b.len(),
                        py_b.get(first_diff..first_diff + 16),
                        rs_b.get(first_diff..first_diff + 16)
                    );
                }
            }
        }
    }
}

#[test]
fn parity_accel_matches_c_library() {
    let words: [u32; 12] = [
        0xD503_201F, // 0x00: nop
        0xAA12_03E0, // 0x04: mov x0, x18
        0xD400_0021, // 0x08: svc #1
        0xD53B_D048, // 0x0c: mrs x8, tpidr_el0
        0xD51B_D048, // 0x10: msr tpidr_el0, x8
        0xD53B_D069, // 0x14: mrs x9, tpidrro_el0
        0xD53B_E02A, // 0x18: mrs x10, cntpct_el0
        0xD53B_E04B, // 0x1c: mrs x11, cntvct_el0
        0xD53B_002C, // 0x20: mrs x12, ctr_el0
        0xCB20_63FF, // 0x24: sub sp, sp, x0
        0xCB32_63FF, // 0x28: sub sp, sp, x18
        0x35FF_FFE8, // 0x2c: cbnz w8, -4
    ];
    let img = pack_u32(&words);
    assert_eq!(
        polar_nso_rewrite::accel::x18_filter(&img, 0, img.len()),
        vec![0x04, 0x28]
    );
    let (kinds, spins) =
        polar_nso_rewrite::accel::scan_ranges(&img, &[(0, img.len())], 512).unwrap();
    let kind_tuples: Vec<(u32, u32, u32)> = kinds
        .iter()
        .map(|k| (k.off, k.kind as u32, k.param))
        .collect();
    assert_eq!(
        kind_tuples,
        vec![
            (0x08, 1, 1),
            (0x0c, 2, 0),
            (0x10, 3, 0),
            (0x14, 4, 0),
            (0x18, 5, 10),
            (0x1c, 6, 11),
            (0x20, 7, 12),
            (0x24, 8, 0),
        ]
    );
    assert_eq!(spins.len(), 1);
    assert_eq!((spins[0].tgt, spins[0].src), (0x28, 0x2c));
}

#[test]
fn parity_nso_match_recipe_and_fingerprint() {
    if !python_has_capstone5() {
        eprintln!("skipping python parity test: capstone 5 not installed in python3");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let bid = "2233445566778899AABBCCDDEEFF001122334455";
    let mut fns = BTreeMap::new();
    let caller = vec![
        asm::adrp(8, 0x100, 0x2200).unwrap(),
        asm::addi(8, 8, 0x200, 0),
        0xAA17_03E0, // mov x0, x23 (cut at +8 = 0x108)
        asm::bl(0x10c, 0x500).unwrap(),
        0x5400_0040, // b.eq +8
        NOP,
        0xD65F_03C0, // ret
    ];
    let callee = vec![0xD280_0020, 0xD65F_03C0, 0xE7FF_DEFE]; // includes TRAP_WORD
    fns.insert(0x100, caller);
    fns.insert(0x500, callee);
    let nso_bytes = make_fde_nso(&fns, &[], b"", bid);
    let nso_path = tmp.path().join("main");
    fs::write(&nso_path, &nso_bytes).unwrap();

    let py = Command::new("python3")
        .arg(repo_root().join("dm/tools/nso_match.py"))
        .arg(&nso_path)
        .args(["0x108", "e00317aa", "e0124091", "heap"])
        .output()
        .unwrap();
    assert!(
        py.status.success(),
        "py nso_match failed: {}",
        String::from_utf8_lossy(&py.stderr)
    );

    let rs = Command::new(polar_tool_bin())
        .arg("nso-match")
        .arg(&nso_path)
        .args(["0x108", "e00317aa", "e0124091", "heap"])
        .output()
        .unwrap();
    assert!(
        rs.status.success(),
        "rs nso-match failed: {}",
        String::from_utf8_lossy(&rs.stderr)
    );

    let py_json: serde_json::Value = serde_json::from_slice(&py.stdout).unwrap();
    let rs_json: serde_json::Value = serde_json::from_slice(&rs.stdout).unwrap();
    assert_eq!(py_json, rs_json, "nso_match JSON recipe differs!");

    // Also verify MatchImage relocation match in-process.
    let mut moved_fns = BTreeMap::new();
    moved_fns.insert(
        0x800,
        vec![
            asm::adrp(8, 0x800, 0x2980).unwrap(),
            asm::addi(8, 8, 0x980, 0),
            0xAA17_03E0,
            asm::bl(0x80c, 0x1200).unwrap(),
            0x5400_0040,
            NOP,
            0xD65F_03C0,
        ],
    );
    moved_fns.insert(0x1200, vec![0xD280_0020, 0xD65F_03C0, 0xE7FF_DEFE]);
    let moved_nso = make_fde_nso(&moved_fns, &[], b"", bid);
    let m = polar_core::nso::load(&moved_nso, "moved").unwrap();
    let mut mimg = MatchImage::new(&m.image, m.text_end()).unwrap();
    let fp = mimg.fingerprint(0x800).unwrap();
    assert_eq!(fp, rs_json["fingerprints"][0].as_str().unwrap());
}

#[test]
fn parity_loader_census_matches_python() {
    let tmp = TempDir::new().unwrap();
    // Build a minimal NSO0 with a direct-global loader for "glEnable" and 2 external loads.
    let mut text = vec![0u8; 0x1000];
    put_u32(&mut text, 0, 0x1400_0002);
    put_u32(&mut text, 4, 0x1000); // MOD0 at ro_off=0x1000
                                   // Loader at 0x100:
                                   //   0x100: adrp x0, 0x1100 ("glEnable")
                                   //   0x104: add x0, x0, #0x100
                                   //   0x108: bl 0x200
                                   //   0x10c: adrp x8, 0x2000 (global slot at 0x2010)
                                   //   0x110: str x0, [x8, #0x10]
                                   //   0x114: ret
    put_u32(&mut text, 0x100, asm::adrp(0, 0x100, 0x1100).unwrap());
    put_u32(&mut text, 0x104, asm::addi(0, 0, 0x100, 0));
    put_u32(&mut text, 0x108, asm::bl(0x108, 0x200).unwrap());
    put_u32(&mut text, 0x10c, asm::adrp(8, 0x10c, 0x2000).unwrap());
    put_u32(&mut text, 0x110, asm::strx(0, 8, 2)); // [x8, #0x10]
    put_u32(&mut text, 0x114, 0xD65F_03C0);
    // Caller outside loader at 0x300 loading [0x2010] twice:
    put_u32(&mut text, 0x300, asm::adrp(9, 0x300, 0x2000).unwrap());
    put_u32(&mut text, 0x304, asm::ldrx(8, 9, 2));
    put_u32(&mut text, 0x308, asm::blr(8));
    put_u32(&mut text, 0x30c, asm::adrp(9, 0x30c, 0x2000).unwrap());
    put_u32(&mut text, 0x310, asm::ldrx(8, 9, 2));
    put_u32(&mut text, 0x314, 0xD65F_03C0);

    let mut ro = vec![0u8; 0x1000];
    ro[0..4].copy_from_slice(b"MOD0");
    put_i32(&mut ro, 4, 0x20);
    ro[0x100..0x109].copy_from_slice(b"glEnable\0");
    let data = vec![0u8; 0x1000];
    let nso_bytes = make_nso(&text, &ro, &data, "AABBCCDDEEFF00112233445566778899");
    let p = tmp.path().join("main");
    fs::write(&p, &nso_bytes).unwrap();

    let py = Command::new("python3")
        .arg(repo_root().join("dm/tools/loader_census.py"))
        .arg(&p)
        .args(["--sites", "glEnable"])
        .output()
        .unwrap();
    assert!(
        py.status.success(),
        "{}",
        String::from_utf8_lossy(&py.stderr)
    );

    let rs = Command::new(polar_tool_bin())
        .arg("loader-census")
        .arg(&p)
        .args(["--sites", "glEnable"])
        .output()
        .unwrap();
    assert!(
        rs.status.success(),
        "{}",
        String::from_utf8_lossy(&rs.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&py.stdout),
        String::from_utf8_lossy(&rs.stdout)
    );
}

#[test]
fn parity_patch_nso_core_all_features_0_byte_diff() {
    if !python_has_capstone5() {
        eprintln!("skipping python parity test: capstone 5 not installed in python3");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let bid = "11223344556677889900AABBCCDDEEFF11223344";

    let mut fns: BTreeMap<usize, Vec<u32>> = BTreeMap::new();

    // Fn 0x100: x18 plain, casp, csel (select), sysreg (tpidr/tpidrro/ctr incl x18), svc, cntpct, cntvct, sp_align, cond, pcrel, blr, sp
    fns.insert(
        0x100,
        vec![
            0x9100_0652, // 0x100: add x18, x18, #1 (plain)
            0x0820_7C00 | (1 << 30) | (1 << 22) | (18 << 16) | (1 << 15) | (16 << 5) | 4, // 0x104: caspal x18, x19, x4, x5, [x16]
            0x1A80_C000 | (1 << 31) | (12 << 16) | (18 << 5) | 11, // 0x108: csel x11, x18, x12, gt (select, x9 dead)
            asm::movx(9, 0),  // 0x10c: kills x9 for select_scratch proof
            0xD53B_D048,      // 0x110: mrs x8, tpidr_el0
            0xD51B_D048,      // 0x114: msr tpidr_el0, x8
            0xD53B_D069,      // 0x118: mrs x9, tpidrro_el0
            0xD53B_D040 | 18, // 0x11c: mrs x18, tpidr_el0 (slot_copy)
            0xD53B_D060 | 18, // 0x120: mrs x18, tpidrro_el0 (slot_copy)
            0xD51B_D040 | 18, // 0x124: msr tpidr_el0, x18 (slot_copy)
            0xD53B_0020 | 18, // 0x128: mrs x18, ctr_el0 (slot_copy)
            0xD53B_002C,      // 0x12c: mrs x12, ctr_el0 (inline movz)
            0xD400_04C1,      // 0x130: svc #0x26
            0xD53B_E02A,      // 0x134: mrs x10, cntpct_el0
            0xD53B_E04B,      // 0x138: mrs x11, cntvct_el0
            0xCB20_63FF,      // 0x13c: sub sp, sp, x0 (sp_align)
            0xB500_0052,      // 0x140: cbnz x18, +8 (0x148)
            asm::adrp(18, 0x144, 0x2000).unwrap(), // 0x144: adrp x18, 0x2000 (pcrel)
            asm::blr(18),     // 0x148: blr x18
            0x9100_025F,      // 0x14c: mov sp, x18 (site_sp)
            0xD65F_03C0,      // 0x150: ret
        ],
    );

    // Fn 0x200: exclusive_ordered + exclusive_swap_spill + odd_sp_frame
    fns.insert(
        0x200,
        vec![
            0x885F_7C41, // 0x200: ldxr w1, [x2] -> ldaxr
            0x8804_7C41, // 0x204: stxr w4, w1, [x2] -> stlxr
            0xC85F_FD09, // 0x208: ldaxr x9, [x8] (swap spill)
            0xF900_53E9, // 0x20c: str x9, [sp, #0xa0]
            0xC809_FD1F, // 0x210: stlxr w9, xzr, [x8]
            0x35FF_FFA9, // 0x214: cbnz w9, -12 (0x208)
            0xD100_63FF, // 0x218: sub sp, sp, #0x18 (odd sp frame)
            0xF900_03E0, // 0x21c: str x0, [sp]
            0x9100_63FF, // 0x220: add sp, sp, #0x18
            0xD65F_03C0, // 0x224: ret
        ],
    );

    // Fn 0x300: exclusive window with x18 and internal branch
    let cbz = |reg: u32, frm: i64, to: i64| -> u32 {
        0x3400_0000 | ((((to - frm) >> 2) as u32 & 0x7FFFF) << 5) | reg
    };
    let ldaxrb18 = 0x085F_FC00 | (1 << 5) | 18;
    let stlxrb = 0x0800_FC00 | (2 << 16) | (1 << 5) | 3;
    let clrex = 0xD503_3F5F;
    fns.insert(
        0x300,
        vec![
            ldaxrb18,
            cbz(18, 0x304, 0x310),
            clrex,
            asm::b(0x30c, 0x318).unwrap(),
            stlxrb,
            cbz(2, 0x314, 0x300),
            0xD65F_03C0,
        ],
    );

    // Fn 0x400: store-first compare-exchange split window
    fns.insert(
        0x400,
        vec![
            asm::b(0x400, 0x420).unwrap(),
            0xC802_FC23,
            asm::cbnzw(2, 0x408, 0x420).unwrap(),
            asm::b(0x40c, 0x434).unwrap(),
            clrex,
            NOP,
            asm::b(0x418, 0x420).unwrap(),
            NOP,
            0xC85F_FC24,
            asm::cmpr(4, 18),
            asm::beq(0x428, 0x404).unwrap(),
            asm::b(0x42c, 0x410).unwrap(),
            NOP,
            0xD65F_03C0,
        ],
    );

    // Fn 0x500: jump_solver offset jump table (table in .rodata at 0x2080)
    let table_addr = 0x2080i64;
    fns.insert(
        0x500,
        vec![
            asm::adrp(4, 0x500, table_addr).unwrap(),
            asm::addi(4, 4, (table_addr & 0xFFF) as u32, 0),
            0xB940_0BE0 | 18,                    // 0x508: ldr w18, [sp, #8]
            0x7100_001F | (3 << 10) | (18 << 5), // 0x50c: cmp w18, #3
            0x5400_0008 | ((((0x534 - 0x510) >> 2) as u32 & 0x7FFFF) << 5), // 0x510: b.hi 0x534
            0xB8A0_7800 | (18 << 16) | (4 << 5) | 18, // 0x514: ldrsw x18, [x4, x18, lsl #2]
            asm::addr(18, 18, 4),                // 0x518: add x18, x18, x4
            asm::br(18),                         // 0x51c: br x18
            0xD65F_03C0,                         // 0x520
            0xD65F_03C0,                         // 0x524
            0xD65F_03C0,                         // 0x528
            0xD65F_03C0,                         // 0x52c
            0xD65F_03C0,                         // 0x530
            0xD65F_03C0,                         // 0x534
        ],
    );
    let mut table_bytes = Vec::new();
    for t in [0x520i32, 0x524, 0x528, 0x52c] {
        table_bytes.extend_from_slice(&(t - table_addr as i32).to_le_bytes());
    }
    table_bytes.extend_from_slice(&0x1000i32.to_le_bytes());

    // Fn 0x600: framed tail call (`br x18`)
    fns.insert(
        0x600,
        vec![
            0xA9BF_7BFD, // stp x29, x30, [sp, #-0x10]!
            0x9100_03FD, // mov x29, sp
            0xB400_00A1, // cbz x1, +0x14 (0x61c)
            0xF940_0812, // ldr x18, [x0, #0x10]
            0xAA01_03E0, // mov x0, x1
            0xA8C1_7BFD, // ldp x29, x30, [sp], #0x10
            0xD61F_0240, // br x18
            0x9400_0400, // bl out
            0,           // udf #0
        ],
    );

    // Fn 0x700: spin waits (plain poll + lock wait without poll)
    fns.insert(
        0x700,
        vec![
            0xB940_0008, // 0x700: ldr w8, [x0]
            0x34FF_FFE8, // 0x704: cbz w8, 0x700
            0x885F_FC08, // 0x708: ldaxr w8, [x0]
            0x35FF_FFE8, // 0x70c: cbnz w8, 0x708
            0x8809_7C0A, // 0x710: stxr w9, w10, [x0]
            0x35FF_FFA9, // 0x714: cbnz w9, 0x708
            0xD65F_03C0, // 0x718: ret
        ],
    );

    let nso_bytes = make_fde_nso(&fns, &[(0x80, table_bytes)], b"\x11\x22\x33\x44", bid);
    let src = tmp.path().join("test_mod");
    fs::write(&src, &nso_bytes).unwrap();

    // Also create an ExeFS patch folder modifying an unused text cave + .data.
    let exefs_dir = tmp.path().join("exefs_mod");
    fs::create_dir(&exefs_dir).unwrap();
    let pch = format!(
        "@nsobid-{bid}\n@flag offset_shift 0x100\n@enabled\n00000150 {:08x}\n00000800 {:08x}{:08x}\n00000820 {:08x}\n00004004 AABBCCDD\n",
        asm::b(0x150, 0x800).unwrap().swap_bytes(),
        0x1100_0652u32.swap_bytes(),
        0xD65F_03C0u32.swap_bytes(),
        0x1100_0652u32.swap_bytes(),
    );
    fs::write(exefs_dir.join("test.pchtxt"), pch).unwrap();

    for target in ["android", "apple"] {
        let py_out = tmp.path().join(format!("py_{target}"));
        let rs_out_j1 = tmp.path().join(format!("rs_{target}_j1"));
        let rs_out_j2 = tmp.path().join(format!("rs_{target}_j2"));

        let py = Command::new("python3")
            .arg(repo_root().join("dm/tools/patch_nso.py"))
            .arg(&src)
            .arg(&py_out)
            .arg("subsdk0")
            .args(["--target", target])
            .env("DM_GAME", "")
            .env("DM_REWRITE_J", "1")
            .env("DM_EXEFS_PATCHES", &exefs_dir)
            .output()
            .unwrap();
        assert!(
            py.status.success(),
            "py patch_nso ({target}) failed:\n{}\n{}",
            String::from_utf8_lossy(&py.stdout),
            String::from_utf8_lossy(&py.stderr)
        );

        for (out_dir, jobs) in [(&rs_out_j1, "1"), (&rs_out_j2, "2")] {
            let rs = Command::new(polar_tool_bin())
                .arg("patch-nso")
                .arg(&src)
                .arg(out_dir)
                .arg("subsdk0")
                .args(["--target", target])
                .env("DM_GAME", "")
                .env("DM_REWRITE_J", jobs)
                .env("DM_EXEFS_PATCHES", &exefs_dir)
                .output()
                .unwrap();
            assert!(
                rs.status.success(),
                "rs patch-nso ({target}, J={jobs}) failed:\n{}\n{}",
                String::from_utf8_lossy(&rs.stdout),
                String::from_utf8_lossy(&rs.stderr)
            );
            assert_dir_files_identical(
                &py_out,
                out_dir,
                "subsdk0",
                &[
                    "patched.bin",
                    "fixups.tsv",
                    "gates.tsv",
                    "sites.tsv",
                    "cuts.tsv",
                    "changed.tsv",
                    "obs.tsv",
                    "exefs.tsv",
                ],
            );
        }
    }
}

#[test]
fn parity_patch_nso_invalid_workers_and_cancel() {
    for bad in ["0", "-1", "many"] {
        let out = Command::new(polar_tool_bin())
            .args(["patch-nso", "not-a-module", "unused", "main"])
            .env("DM_REWRITE_J", bad)
            .output()
            .unwrap();
        assert!(!out.status.success());
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            combined.contains("[RED] DM_REWRITE_J must be a positive integer"),
            "missing [RED] error for DM_REWRITE_J={bad}: {combined}"
        );
    }

    // Cooperative CancelToken exits with EXIT_INTERRUPTED (130).
    let cancel = CancelToken::new();
    cancel.cancel();
    let cfg = RewriteConfig {
        src: PathBuf::from("unused"),
        outdir: PathBuf::from("unused"),
        name: "main".to_owned(),
        target: RewriteTarget::Android,
    };
    let env = EnvOverlay::from_pairs(["DM_REWRITE_J=1"]);
    let log = LogSink::in_memory();
    let mut hooks = NoopHooks;
    let err = rewrite_file(&cfg, &mut hooks, &env, &log, &cancel).unwrap_err();
    assert_eq!(err.exit_code(), EXIT_INTERRUPTED);
}

#[test]
fn parity_jump_solver_edge_cases() {
    let mut md = Arm64Disasm::new(true).unwrap();
    let table = 0x4000usize;
    let mut img = vec![0u8; 0x6000];
    // Complemented index (Return of the Obra Dinn): tst w17,#7; b.eq; mvn w17,w17; and x18,x17,#7 -> 7 entries
    let targets: [u64; 7] = [44, 48, 52, 56, 60, 64, 68];
    for (i, &t) in targets.iter().enumerate() {
        put_i32(&mut img, table + 4 * i, t as i32 - table as i32);
    }
    put_i32(&mut img, table + 28, 0x1000);
    let mut words = vec![
        asm::adrp(16, 0, table as i64).unwrap(),
        asm::addi(16, 16, 0, 0),
        0xB940_0BE0 | 17,                         // ldr w17, [sp, #8]
        0x7200_0000 | (2 << 10) | (17 << 5) | 31, // tst w17, #7
        0x5400_0000 | ((((72 - 16) >> 2) as u32 & 0x7FFFF) << 5), // b.eq 72
        0x2A20_03E0 | (17 << 16) | 17,            // mvn w17, w17
        0x9240_0000 | (2 << 10) | (17 << 5) | 18, // and x18, x17, #7
        0xB8A0_7800 | (18 << 16) | (16 << 5) | 18, // ldrsw x18, [x16, x18, lsl #2]
        asm::addr(18, 18, 16),
        asm::br(18),
    ];
    words.resize(words.len() + 10, 0xD65F_03C0);
    let code = pack_u32(&words);
    let insl = md.disasm_strict(&code, 0);
    let (found, _) = jump_solver::solve(&insl, &img, &md, &[], &[], &BTreeMap::new(), true);
    assert_eq!(found.get(&36).map(Vec::as_slice), Some(targets.as_slice()));

    // Verify exefs_patch fail-closed on conflicting writes.
    let tmp = TempDir::new().unwrap();
    let d1 = tmp.path().join("a");
    let d2 = tmp.path().join("b");
    fs::create_dir(&d1).unwrap();
    fs::create_dir(&d2).unwrap();
    let bid = "11223344556677889900AABBCCDDEEFF";
    fs::write(
        d1.join("p.pchtxt"),
        format!("@nsobid-{bid}\n@flag offset_shift 0x100\n@enabled\n00000008 0102\n"),
    )
    .unwrap();
    fs::write(
        d2.join("q.pchtxt"),
        format!("@nsobid-{bid}\n@flag offset_shift 0x100\n@enabled\n00000008 05\n"),
    )
    .unwrap();
    let files = exefs_patch::files_for(
        &[
            d1.to_string_lossy().into_owned(),
            d2.to_string_lossy().into_owned(),
        ],
        &bid.to_ascii_lowercase(),
    )
    .unwrap();
    let mut buf = vec![0u8; 32];
    assert!(exefs_patch::apply(&mut buf, 32, &files).is_err());
    assert_eq!(buf, vec![0u8; 32]);
}
