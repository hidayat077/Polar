//! Phase 2 (WU-2.1, WU-2.2, WU-2.3) cross-language parity tests comparing Rust
//! `polar-containers` implementations directly against the reference Python modules.

use std::path::{Path, PathBuf};
use std::process::Command;

use polar_containers::{boot_nro, cpk, cra, forge, frostbite, kit, lspk, smash_arc, ttdat, uepak};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("repo root")
        .to_path_buf()
}

fn py_stdout(code: &str) -> String {
    let root = repo_root();
    let out = Command::new("python3")
        .arg("-c")
        .arg(code)
        .current_dir(&root)
        .output()
        .expect("spawn python3");
    assert!(
        out.status.success(),
        "python3 failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[test]
fn cra_unscramble_and_2021_match_python_byte_for_byte() {
    let paths = [
        "shader/font/font.fsha",
        "model/hero_01.bfr",
        "a/b",
        "x.bin",
        "stage/court_grass.arc",
        "ui/menu_0.lyt",
        "fx/ball_trail.vfxb",
        "sound/bgm_main.fstm",
    ];
    let raw: Vec<u8> = (0..64u8)
        .map(|i| i.wrapping_mul(37).wrapping_add(13))
        .collect();
    let raw_hex: String = raw.iter().map(|b| format!("{b:02x}")).collect();

    for path in paths {
        let py = py_stdout(&format!(
            "import sys; sys.path.insert(0, 'dm/gfx/tools'); import cra; \
             raw = bytes.fromhex('{raw_hex}'); \
             out, tot = cra.unscramble({path:?}, raw); \
             p21 = cra.plain_2021({path:?}, raw); \
             print(f'{{cra.key({path:?}):08x}}|{{out.hex()}}|{{tot:016x}}|{{p21.hex()}}')"
        ));
        let (rs_out, rs_tot) = cra::unscramble(path, &raw);
        let rs_p21 = cra::plain_2021(path, &raw).expect("plain_2021");
        let rs_out_hex: String = rs_out.iter().map(|b| format!("{b:02x}")).collect();
        let rs_p21_hex: String = rs_p21.iter().map(|b| format!("{b:02x}")).collect();
        let rs = format!(
            "{:08x}|{rs_out_hex}|{rs_tot:016x}|{rs_p21_hex}",
            cra::key(path)
        );
        assert_eq!(rs, py, "CRA mismatch for path {path}");
    }
}

#[test]
fn cpk_unmask_and_hashes_match_python() {
    let sample: Vec<u8> = (0..96u8)
        .map(|i| i.wrapping_mul(19).wrapping_add(7))
        .collect();
    let hex: String = sample.iter().map(|b| format!("{b:02x}")).collect();
    let py = py_stdout(&format!(
        "import sys; sys.path.insert(0, 'dm/gfx/tools'); sys.path.insert(0, 'dm/tools'); \
         import cpk, frostbite, ttdat, smash_arc, boot_nro; \
         u = cpk.unmask(bytes.fromhex('{hex}')).hex(); \
         fh = frostbite.name_hash('CompiledBytecode'); \
         th = ttdat.name_hash('/shaders/main.nnx_shaders'); \
         sh = smash_arc.hash40('nro'); \
         mt = boot_nro.mt19937(0x76); \
         mvals = [next(mt) for _ in range(6)]; \
         print(f'{{u}}|{{fh:08x}}|{{th:016x}}|{{sh:016x}}|{{mvals}}')"
    ));
    let rs_u: String = cpk::unmask(&sample)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let rs_fh = frostbite::name_hash("CompiledBytecode");
    let rs_th = ttdat::name_hash("/shaders/main.nnx_shaders");
    let rs_sh = smash_arc::hash40("nro");
    let mut mt = boot_nro::Mt19937::new(0x76);
    let rs_mvals: Vec<u32> = (0..6).map(|_| mt.next_u32()).collect();
    let rs = format!("{rs_u}|{rs_fh:08x}|{rs_th:016x}|{rs_sh:016x}|{rs_mvals:?}");
    assert_eq!(rs, py);
}

#[test]
fn uepak_aes_and_city64_match_python_across_sizes() {
    let key: [u8; 32] = core::array::from_fn(|i| (i as u8).wrapping_mul(11).wrapping_add(3));
    let data: Vec<u8> = (0..64u8)
        .map(|i| i.wrapping_mul(29).wrapping_add(5))
        .collect();
    let key_hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
    let data_hex: String = data.iter().map(|b| format!("{b:02x}")).collect();

    let py_aes = py_stdout(&format!(
        "import sys; sys.path.insert(0, 'dm/gfx/tools'); import uepak; \
         print(uepak.aes_decrypt_py(bytes.fromhex('{key_hex}'), bytes.fromhex('{data_hex}')).hex())"
    ));
    let rs_aes: String = uepak::aes_decrypt(&key, &data)
        .expect("aes_decrypt")
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(rs_aes, py_aes);

    // CityHash64 across all length branches (0, 3, 7, 12, 24, 48, 80, 192)
    let lengths = [0usize, 1, 3, 4, 7, 8, 16, 17, 32, 33, 64, 65, 130, 257];
    let py_city = py_stdout(&format!(
        "import sys; sys.path.insert(0, 'dm/gfx/tools'); import uepak; \
         lens = {lengths:?}; \
         out = [f'{{uepak.city64(bytes((i*31+7)&0xff for i in range(n))):016x}}' for n in lens]; \
         print(','.join(out))"
    ));
    let rs_city: Vec<String> = lengths
        .iter()
        .map(|&n| {
            let buf: Vec<u8> = (0..n)
                .map(|i| (i.wrapping_mul(31).wrapping_add(7) & 0xff) as u8)
                .collect();
            format!("{:016x}", uepak::city64(&buf))
        })
        .collect();
    assert_eq!(rs_city.join(","), py_city);
}

#[test]
fn kit_forge_lspk_synthetic_parity() {
    // Verify kit LZ4X cross-block match against Python kit.decompress
    let mut stream = Vec::new();
    stream.extend_from_slice(&5u32.to_le_bytes());
    stream.push(0x40);
    stream.extend_from_slice(b"WXYZ");
    stream.extend_from_slice(&3u32.to_le_bytes());
    stream.push(0x05);
    stream.extend_from_slice(&4u16.to_le_bytes());
    let stream_hex: String = stream.iter().map(|b| format!("{b:02x}")).collect();
    let py_kit = py_stdout(&format!(
        "import sys; sys.path.insert(0, 'dm/gfx/tools'); import kit; \
         print(kit.decompress(bytes.fromhex('{stream_hex}')).hex())"
    ));
    let rs_kit: String = kit::decompress(&stream)
        .expect("kit decompress")
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(rs_kit, py_kit);

    // Verify forge THFIRE stored block decoding
    let mut thfire = Vec::new();
    thfire.extend_from_slice(&forge::THFIRE_MAGIC);
    thfire.extend_from_slice(&3u16.to_le_bytes()); // ver
    thfire.push(10); // comp
    thfire.extend_from_slice(&0u32.to_le_bytes());
    thfire.extend_from_slice(&1u32.to_le_bytes()); // 1 chunk
    thfire.extend_from_slice(&12u32.to_le_bytes()); // raw
    thfire.extend_from_slice(&12u32.to_le_bytes()); // packed == raw (stored)
    thfire.extend_from_slice(&0u32.to_le_bytes()); // crc
    thfire.extend_from_slice(b"GPUCODEONLY\0");
    let blocks = forge::decode_blocks::<fn(&[u8], usize) -> polar_core::Result<Vec<u8>>>(
        &thfire, None, "test",
    )
    .expect("forge decode");
    assert_eq!(blocks, vec![b"GPUCODEONLY\0".to_vec()]);

    // Verify lspk BSHD v1 uncompressed section parsing
    let mut bshd_body = Vec::new();
    bshd_body.extend_from_slice(b"\xff\xff\xff\xff\x01\x01"); // header, count=1
    bshd_body.push(1); // stage=vs
    bshd_body.extend_from_slice(&15u32.to_le_bytes()); // offset = 6 + 9
    bshd_body.extend_from_slice(&4u32.to_le_bytes()); // size = 4
    bshd_body.extend_from_slice(b"\x91\x68\x86\x19");
    let mut bshd = Vec::new();
    bshd.extend_from_slice(&(bshd_body.len() as u32).to_be_bytes());
    bshd.extend_from_slice(&bshd_body);
    let secs = lspk::bshd_sections(&bshd, "test").expect("bshd_sections");
    assert_eq!(secs, vec![(1u8, b"\x91\x68\x86\x19".to_vec())]);
}
