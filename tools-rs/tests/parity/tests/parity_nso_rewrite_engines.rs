//! Phase 5 WU-5B parity tests: Rust `polar-nso-rewrite` engine detectors,
//! `sdk_patches`, `fps_target`, `scene_res`, `nvn_slots_got`, `arm32_asm`,
//! `arm32_thumb`, and `libarm32_xlate.so` FFI against Python.

use std::path::PathBuf;
use std::process::Command;

use polar_core::EnvOverlay;
use polar_nso_rewrite::arm32::{asm, thumb, xlate_ffi};
use polar_nso_rewrite::engine::{monolith, re_snowdrop, ue, unity};
use polar_nso_rewrite::fps_target;
use polar_nso_rewrite::nvn_slots_got;
use polar_nso_rewrite::scene_res;
use polar_nso_rewrite::sdk_patches;
use tempfile::TempDir;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn run_py(script: &str) -> String {
    let out = Command::new("python3")
        .arg("-c")
        .arg(script)
        .current_dir(repo_root())
        .output()
        .expect("python3 failed to run");
    assert!(
        out.status.success(),
        "python3 failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf8 stdout")
}

#[test]
fn parity_arm32_asm_matches_python() {
    let lines = [
        "add r0, r1, #1",
        "addne r1, r5, r2, lsr #2",
        "subs r0, r0, #7",
        "and r1, r1, r5, lsl #1",
        "orr r2, r3, r4",
        "mov r0, #0xff",
        "movs r1, r2",
        "mvn r3, #0",
        "mov r0, #-1",
        "cmp r0, #0x2f",
        "cmpeq r1, #0",
        "tst r2, r3",
        "lsls r0, r1, #2",
        "lsr r1, r6, r3",
        "ldr r0, [r5, fp, lsl #2]",
        "ldrb r1, [fp, r4]",
        "str r8, [sp, #-4]!",
        "ldr r8, [sp], #4",
        "ldrh r0, [r1, #8]",
        "ldrsb r1, [fp]",
        "push {r4, r5, r6, lr}",
        "pop {r4, r5, r6, pc}",
        "stm r3!, {r0, r1, r2}",
        "clz r0, r1",
        "uxtb r2, r3",
        "sxtb r2, r3",
        "uxtab r2, r2, r0",
        "movw r0, #0x1234",
        "movt r0, #0x5678",
        "bx ip",
        "nop",
        "vmov s0, r1",
        "vmov r1, s0",
        "vmov.f32 s5, s17",
        "vadd.f32 s1, s3, s5",
        "vdiv.f32 s0, s4, s2",
        "vldr s5, [r1, #4]",
        "vstr s5, [r2, #8]",
        "vpush {s16-s19}",
        "vpop {d8}",
        "vcvt.f32.s32 s2, s3",
        "vseleq.f32 s0, s0, s2",
        "vsqrt.f32 s0, s0",
        "vneg.f32 s0, s0",
    ];
    let py_list = serde_json::to_string(&lines[..]).expect("json");
    let py_out = run_py(&format!(
        "import sys, json; sys.path.insert(0, 'dm/tools'); import arm32_asm as a\n\
         for l in json.loads({py_list:?}): print(f'{{a.assemble(l):08x}}')"
    ));
    let py_words: Vec<&str> = py_out.lines().collect();
    assert_eq!(py_words.len(), lines.len());
    for (line, want) in lines.iter().zip(py_words) {
        let got = format!("{:08x}", asm::assemble(line).expect(line));
        assert_eq!(got, want, "mismatch for {line}");
    }
    assert!(asm::assemble("frobnicate r0, r1").is_err());
}

#[test]
fn parity_arm32_thumb_matches_python() {
    // ARM `blx #8` at offset 0 jumping to Thumb function at offset 8:
    //   push {r4, lr}; adds r0, r4, #1; pop {r4, pc}
    let mut text = vec![0u8; 32];
    // BLX imm to offset 8 from PC 0 (offset = 8 - 8 = 0, H=0) => 0xFA000000
    text[0..4].copy_from_slice(&0xFA00_0000u32.to_le_bytes());
    // push {r4, lr} = 0xB510
    text[8..10].copy_from_slice(&0xB510u16.to_le_bytes());
    // adds r0, r4, #1 = 0x1C60
    text[10..12].copy_from_slice(&0x1C60u16.to_le_bytes());
    // pop {r4, pc} = 0xBD10
    text[12..14].copy_from_slice(&0xBD10u16.to_le_bytes());

    let seen = thumb::decode(&text).expect("thumb decode");
    let recs = thumb::records(&seen).expect("thumb records");

    let tmp = TempDir::new().expect("tempdir");
    let bin = tmp.path().join("text.bin");
    std::fs::write(&bin, &text).expect("write");
    let py_hex = run_py(&format!(
        "import sys; sys.path.insert(0, 'dm/tools'); import arm32_thumb as t\n\
         d = open({:?}, 'rb').read()\n\
         print(t.records(t.decode(d)).hex())",
        bin.display().to_string()
    ));
    let rs_hex: String = recs.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(rs_hex, py_hex.trim());
}

#[test]
fn parity_arm32_xlate_ffi_missing_lib() {
    let env = EnvOverlay::empty();
    let res = xlate_ffi::Arm32XlateLib::load(Some("/nonexistent/libarm32_xlate.so"), &env);
    assert!(res.is_err());
}

#[test]
fn parity_sdk_patches_registered_and_empty() {
    let py_out = run_py(
        "import sys, json; sys.path.insert(0, 'dm/tools'); import sdk_patches\n\
         print(json.dumps({k: [[o, a, b, r] for o, a, b, r in v] for k, v in sdk_patches.CUTS.items()}))",
    );
    let parsed: serde_json::Value = serde_json::from_str(py_out.trim()).expect("json");
    let obj = parsed.as_object().expect("dict");
    for (bid, arr) in obj {
        let rs = sdk_patches::registered_cuts(bid).expect("bid present");
        let py_arr = arr.as_array().expect("list");
        assert_eq!(rs.len(), py_arr.len());
        for (c, item) in rs.iter().zip(py_arr) {
            let t = item.as_array().expect("tuple");
            assert_eq!(c.offset, t[0].as_u64().expect("off") as usize);
            assert_eq!(c.old_hex, t[1].as_str().expect("old"));
            assert_eq!(c.new_hex, t[2].as_str().expect("new"));
            assert_eq!(c.reason, t[3].as_str().expect("reason"));
        }
    }
    assert!(sdk_patches::registered_cuts("00000000000000000000000000000000").is_none());
}

#[test]
fn parity_nvn_slots_got_matches_python() {
    // Build a minimal image with MOD0, DT_RELA (one R_AARCH64_RELATIVE entry),
    // one loader proc fetch, and one external use site.
    let mut img = vec![0u8; 0x3000];
    // Header jump + MOD0 offset at +4
    img[4..8].copy_from_slice(&0x100u32.to_le_bytes());
    img[0x100..0x104].copy_from_slice(b"MOD0");
    // dyn at 0x120 => rel = +0x20
    img[0x104..0x108].copy_from_slice(&0x20i32.to_le_bytes());
    // DT_RELA (7) = 0x180, DT_RELASZ (8) = 24, DT_NULL (0)
    let write_dyn = |buf: &mut [u8], idx: usize, t: i64, v: u64| {
        let o = 0x120 + idx * 16;
        buf[o..o + 8].copy_from_slice(&t.to_le_bytes());
        buf[o + 8..o + 16].copy_from_slice(&v.to_le_bytes());
    };
    write_dyn(&mut img, 0, 7, 0x180);
    write_dyn(&mut img, 1, 8, 24);
    write_dyn(&mut img, 2, 0, 0);
    // R_AARCH64_RELATIVE (1027): GOT 0x2000 -> slot 0x2100
    img[0x180..0x188].copy_from_slice(&0x2000u64.to_le_bytes());
    img[0x188..0x190].copy_from_slice(&1027u64.to_le_bytes());
    img[0x190..0x198].copy_from_slice(&0x2100i64.to_le_bytes());
    // C string "nvnFoo" at 0x1200
    img[0x1200..0x1207].copy_from_slice(b"nvnFoo\0");

    // Loader at 0x200:
    //   adrp x1, 0x1000
    //   add  x1, x1, #0x200
    //   blr  x19
    //   adrp x8, 0x2000
    //   ldr  x8, [x8, #0]
    //   str  x0, [x8, #0]
    //   ret
    let enc_adrp = |rd: u32, pc: usize, target: usize| -> u32 {
        let diff = ((target as i64 & !0xfff) - (pc as i64 & !0xfff)) >> 12;
        let immlo = (diff as u32) & 3;
        let immhi = ((diff as u32) >> 2) & 0x7ffff;
        0x9000_0000 | (immlo << 29) | (immhi << 5) | rd
    };
    let loader_words = [
        enc_adrp(1, 0x200, 0x1000),
        0x9108_0021u32, // add x1, x1, #0x200
        0xd63f_0260u32, // blr x19
        enc_adrp(8, 0x20c, 0x2000),
        0xf940_0108u32, // ldr x8, [x8, #0]
        0xf900_0100u32, // str x0, [x8, #0]
        0xd65f_03c0u32, // ret
    ];
    for (i, w) in loader_words.iter().enumerate() {
        let o = 0x200 + i * 4;
        img[o..o + 4].copy_from_slice(&w.to_le_bytes());
    }
    // Use site at 0x300: adrp x8, 0x2000; ldr x9, [x8, #0]
    let use_words = [enc_adrp(8, 0x300, 0x2000), 0xf940_0109u32];
    for (i, w) in use_words.iter().enumerate() {
        let o = 0x300 + i * 4;
        img[o..o + 4].copy_from_slice(&w.to_le_bytes());
    }

    let tmp = TempDir::new().expect("tempdir");
    let img_path = tmp.path().join("img.bin");
    let py_tsv = tmp.path().join("py.tsv");
    let py_names = tmp.path().join("py.names");
    std::fs::write(&img_path, &img).expect("write");
    let py_summary = run_py(&format!(
        "import subprocess, sys; r = subprocess.run([sys.executable, 'dm/tools/nvn_slots_got.py', {:?}, '0x200', '0x400', {:?}, {:?}], capture_output=True, text=True, check=True); print(r.stdout, end='')",
        img_path.display().to_string(),
        py_tsv.display().to_string(),
        py_names.display().to_string()
    ));

    let report = nvn_slots_got::analyze(&img, 0x200, 0x400).expect("analyze");
    assert_eq!(
        report.format_tsv(),
        std::fs::read_to_string(&py_tsv).expect("read tsv")
    );
    assert_eq!(
        report.format_names(),
        std::fs::read_to_string(&py_names).expect("read names")
    );
    assert_eq!(report.summary(), py_summary.trim());
}

#[test]
fn parity_scene_res_byml_sarc_zstd() {
    // Build a minimal SARC containing one BYML v7 palette with two ResolutionReduceScale floats.
    let mut byml = vec![0u8; 0x200];
    byml[0..2].copy_from_slice(b"YB");
    byml[2..4].copy_from_slice(&7u16.to_le_bytes());
    byml[4..8].copy_from_slice(&0x10u32.to_le_bytes()); // key table
    byml[8..12].copy_from_slice(&0u32.to_le_bytes()); // string table
    byml[12..16].copy_from_slice(&0x100u32.to_le_bytes()); // root dict

    let keys = [
        "DynamicResolutionParam",
        "LevelPaletteDict",
        "Default",
        "DynamicResolutionLevelParamList",
        "ResolutionReduceScale",
    ];
    let mut kbuf = Vec::new();
    kbuf.extend_from_slice(&(0xC2u32 | ((keys.len() as u32) << 8)).to_le_bytes());
    let mut str_blob = Vec::new();
    let mut offs = Vec::new();
    let hdr_sz = 4 + (keys.len() + 1) * 4;
    for k in keys {
        offs.push((hdr_sz + str_blob.len()) as u32);
        str_blob.extend_from_slice(k.as_bytes());
        str_blob.push(0);
    }
    offs.push((hdr_sz + str_blob.len()) as u32);
    for o in offs {
        kbuf.extend_from_slice(&o.to_le_bytes());
    }
    kbuf.extend_from_slice(&str_blob);
    byml[0x10..0x10 + kbuf.len()].copy_from_slice(&kbuf);

    let write_dict1 = |buf: &mut [u8], at: usize, key_idx: u32, ty: u8, val: u32| {
        buf[at..at + 4].copy_from_slice(&(0xC1u32 | (1u32 << 8)).to_le_bytes());
        buf[at + 4..at + 7].copy_from_slice(&key_idx.to_le_bytes()[..3]);
        buf[at + 7] = ty;
        buf[at + 8..at + 12].copy_from_slice(&val.to_le_bytes());
    };
    write_dict1(&mut byml, 0x100, 0, 0xC1, 0x110);
    write_dict1(&mut byml, 0x110, 1, 0xC1, 0x120);
    write_dict1(&mut byml, 0x120, 2, 0xC1, 0x130);
    write_dict1(&mut byml, 0x130, 3, 0xC0, 0x140);
    // Array of 2 dict elements at 0x140
    byml[0x140..0x144].copy_from_slice(&(0xC0u32 | (2u32 << 8)).to_le_bytes());
    byml[0x144] = 0xC1;
    byml[0x145] = 0xC1;
    byml[0x148..0x14C].copy_from_slice(&0x154u32.to_le_bytes());
    byml[0x14C..0x150].copy_from_slice(&0x164u32.to_le_bytes());
    write_dict1(&mut byml, 0x154, 4, 0xD2, 1.0f32.to_bits());
    write_dict1(&mut byml, 0x164, 4, 0xD2, 0.5f32.to_bits());

    let parsed = scene_res::Byml::parse(&byml, "test.bgyml").expect("parse byml");
    let floats = parsed.floats(&scene_res::PATH_KEYS).expect("floats");
    assert_eq!(floats.len(), 2);
    assert_eq!(floats[0].1, 1.0);
    assert_eq!(floats[1].1, 0.5);

    // Wrap BYML in a SARC archive.
    let name = b"palette.bgyml\0\0\0";
    let doff = 0x14 + 0x1C + 8 + name.len();
    let total = doff + byml.len();
    let mut sarc = vec![0u8; total];
    sarc[0..4].copy_from_slice(b"SARC");
    sarc[4..6].copy_from_slice(&0x14u16.to_le_bytes());
    sarc[6..8].copy_from_slice(&0xFEFFu16.to_le_bytes());
    sarc[8..12].copy_from_slice(&(total as u32).to_le_bytes());
    sarc[12..16].copy_from_slice(&(doff as u32).to_le_bytes());
    sarc[0x14..0x18].copy_from_slice(b"SFAT");
    sarc[0x18..0x1A].copy_from_slice(&12u16.to_le_bytes());
    sarc[0x1A..0x1C].copy_from_slice(&1u16.to_le_bytes());
    // SFAT node at 0x20: hash, attr (has name, offset 0), start 0, end byml.len()
    sarc[0x24..0x28].copy_from_slice(&0x0100_0000u32.to_le_bytes());
    sarc[0x28..0x2C].copy_from_slice(&0u32.to_le_bytes());
    sarc[0x2C..0x30].copy_from_slice(&(byml.len() as u32).to_le_bytes());
    sarc[0x30..0x34].copy_from_slice(b"SFNT");
    sarc[0x34..0x36].copy_from_slice(&8u16.to_le_bytes());
    sarc[0x38..0x38 + name.len()].copy_from_slice(name);
    sarc[doff..].copy_from_slice(&byml);

    let members = scene_res::sarc_members(&sarc, "test.pack").expect("sarc");
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].name, "palette.bgyml");

    let raw = zstd::bulk::Compressor::new(3)
        .expect("comp")
        .compress(&sarc)
        .expect("compress");
    let head = scene_res::frame_header(&raw).expect("hdr");
    let pal = scene_res::Palette {
        path: "Pack/Test.pack.zs".to_owned(),
        part: "palette.bgyml".to_owned(),
        expected: vec![1.0, 0.5],
        raw,
        head,
        dict: None,
        sarc,
        member: members[0].name.clone(),
        start: members[0].start,
        end: members[0].end,
        words: floats,
    };
    assert!(pal.matches());
    let (_, fixed) = pal
        .rewrite(0.75, scene_res::ScaleMode::Fixed)
        .expect("fixed");
    assert_eq!(fixed, vec![0.75, 0.75]);
    let (_, floor) = pal
        .rewrite(0.75, scene_res::ScaleMode::Floor)
        .expect("floor");
    assert_eq!(floor, vec![1.0, 0.75]);
}

#[test]
fn parity_engine_detectors_empty_image_fail_closed() {
    let img = vec![0u8; 0x2000];
    let (cvars, _) = ue::find_cvars_all(&img, 0x1000, 0x1000, 0x1800);
    assert!(cvars.is_empty());
    assert!(ue::find_fixed_rate(&img, 0x1000, 0x1000, 0x1800)
        .0
        .is_none());
    assert!(ue::find_malloc(&img, 0x1000, 0x1000, 0x1800).0.is_none());
    assert!(ue::find_region(&img, 0x1000, 0x1000, 0x1800).0.is_none());
    assert!(ue::find_ring(&img, 0x1000, 0x1000, 0x1800).0.is_none());
    assert!(unity::find_fps(&img, 0x1000, 0x1000, 0x1800).0.is_empty());
    assert!(unity::find_bucket_cut(&img, 0x1000, 0x1000, 0x1800)
        .0
        .is_none());
    assert!(monolith::find_fps(&img, 0x1000, 0x1000, 0x1800).0.is_none());
    assert!(monolith::find_region(&img, 0x1000).0.is_none());
    assert!(re_snowdrop::find_re_engine(&img, 0x1000).0.is_none());
    assert!(re_snowdrop::find_snowdrop_pools(&img, 0x1000).0.is_none());
    assert!(fps_target::find_float(&img, 0x1000, 0x1800, 0x2000)
        .0
        .is_none());
    assert!(fps_target::find_int(&img, 0x1000, 0x1000, 0x1800)
        .0
        .is_none());
}
