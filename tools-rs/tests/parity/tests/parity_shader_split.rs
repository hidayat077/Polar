//! Cross-language parity tests for `polar-shader-split` (`WU-2.4`) against Python
//! `dm/gfx/tools/shader_split.py` and `dm/tools/nro_collect.py`.

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;

use base64::Engine as _;
use flate2::write::{GzEncoder, ZlibEncoder};
use flate2::Compression;
use polar_core::cancel::CancelToken;
use polar_core::env::EnvOverlay;
use polar_core::log::LogSink;
use polar_core::romfs::{RomFile, RomFs};
use polar_shader_split::formats::archives::{
    bnd2_shaders, fzlc_shaders, heaps_shaders, rdhs_shaders, ue3_shaders, vfs2_shaders,
    viper_shader, zip_entries, zip_read_member,
};
use polar_shader_split::formats::engines::{gust_gz, nlg_hsog};
use polar_shader_split::formats::glslc::{civbsf_shaders, glslc_shaders, nvn_dumps};
use polar_shader_split::formats::nintendo::{
    bahs_shaders, bnsh_shaders, ndsr_shaders, sarc_members, ungzip, yaz0,
};
use polar_shader_split::formats::ScanContext;
use polar_shader_split::key::{
    ctl_len, key_ctl, package_record, record_problem, shader_sig, skey, KeySkip, Shaders, CS_MAGIC,
    CTL_MAGIC, GFX_MAGIC, GLSLC_MAGIC,
};
use polar_shader_split::nro_collect::collect_nros;
use polar_shader_split::scanner::{scan_blob, scan_generic_hits, scan_single_file};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

fn repo_root() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .expect("workspace sits at <repo>/tools-rs/tests/parity")
        .to_path_buf()
}

fn run_py(script: &str, envs: &[(&str, &str)]) -> String {
    let root = repo_root();
    let mut cmd = Command::new("python3");
    cmd.arg("-c").arg(script).current_dir(&root);
    cmd.env("DM_GAME", "01005270232F2000");
    for &(k, v) in envs {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("spawn python3");
    assert!(
        out.status.success(),
        "python3 failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf8 stdout")
}

fn make_ctl(len: usize, code_len: usize, seed: u8) -> Vec<u8> {
    let mut ctl = vec![0u8; len];
    ctl[..4].copy_from_slice(&CTL_MAGIC);
    ctl[0x20..0x24].copy_from_slice(&(len as u32).to_le_bytes());
    ctl[0x704..0x708].copy_from_slice(&(code_len as u32).to_le_bytes());
    ctl[0x40] = seed;
    ctl[0x778] = seed.wrapping_add(1);
    ctl
}

fn make_nvn2_ctl(own_len: usize, code_len: usize, stage_byte: u8) -> Vec<u8> {
    let mut ctl = vec![0u8; own_len];
    ctl[..4].copy_from_slice(&CTL_MAGIC);
    ctl[4] = 0xc9;
    ctl[0x30..0x34].copy_from_slice(&(own_len as u32).to_le_bytes());
    ctl[0x44..0x48].copy_from_slice(&(code_len as u32).to_le_bytes());
    if own_len > 0x56 {
        ctl[0x56] = stage_byte;
    }
    ctl
}

fn make_gfx_code(stage_bits: u32, len: usize, seed: u8) -> Vec<u8> {
    let mut code = vec![0u8; len];
    code[..4].copy_from_slice(&GFX_MAGIC);
    let sph0 = (stage_bits << 10) | 0x61;
    code[0x30..0x34].copy_from_slice(&sph0.to_le_bytes());
    if len > 0x80 {
        code[0x80] = seed;
    }
    code
}

fn make_cs_code(len: usize, seed: u8) -> Vec<u8> {
    let mut code = vec![0u8; len];
    code[..4].copy_from_slice(&CS_MAGIC);
    if len > 0x100 {
        code[0x100] = seed;
    }
    code
}

fn make_glslc_single(ctl: &[u8], code: &[u8]) -> Vec<u8> {
    // Valid single-stage GLSLC output with section header at +0x90.
    let soff = 0x120usize;
    let ssz = ctl.len() + code.len();
    let total = soff + ssz;
    let mut d = vec![0u8; total];
    d[..4].copy_from_slice(&GLSLC_MAGIC);
    d[0x44..0x48].copy_from_slice(&(total as u32).to_le_bytes());
    d[0x4c..0x50].copy_from_slice(&1u32.to_le_bytes());
    // section header at +0x90
    d[0x90..0x94].copy_from_slice(&(ssz as u32).to_le_bytes());
    d[0x94..0x98].copy_from_slice(&(soff as u32).to_le_bytes());
    d[0x98..0x9c].copy_from_slice(&0u32.to_le_bytes()); // GPU code type
    d[0x90 + 0x30..0x90 + 0x34].copy_from_slice(&0u32.to_le_bytes()); // co
    d[0x90 + 0x34..0x90 + 0x38].copy_from_slice(&(ctl.len() as u32).to_le_bytes()); // ko
    d[0x90 + 0x38..0x90 + 0x3c].copy_from_slice(&(code.len() as u32).to_le_bytes()); // kn
    d[0x90 + 0x3c..0x90 + 0x40].copy_from_slice(&(ctl.len() as u32).to_le_bytes()); // cn
    d[soff..soff + ctl.len()].copy_from_slice(ctl);
    d[soff + ctl.len()..total].copy_from_slice(code);
    d
}

fn zlib_compress(data: &[u8]) -> Vec<u8> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

fn hex_bytes(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[test]
fn parity_skey_ctl_len_sig_and_package_record() {
    let tmp = TempDir::new().unwrap();
    let ctl_std = make_ctl(0x880, 0x100, 0x11);
    let code_vs = make_gfx_code(1, 0x100, 0x22);
    let ctl_short = make_ctl(0x850, 0x100, 0x33);
    let ctl_n2 = make_nvn2_ctl(0xd8, 0x80, 5);
    let code_n2 = vec![0xab; 0x80];

    let p_ctl_std = tmp.path().join("ctl_std.bin");
    let p_code_vs = tmp.path().join("code_vs.bin");
    let p_ctl_short = tmp.path().join("ctl_short.bin");
    let p_ctl_n2 = tmp.path().join("ctl_n2.bin");
    let p_code_n2 = tmp.path().join("code_n2.bin");
    fs::write(&p_ctl_std, &ctl_std).unwrap();
    fs::write(&p_code_vs, &code_vs).unwrap();
    fs::write(&p_ctl_short, &ctl_short).unwrap();
    fs::write(&p_ctl_n2, &ctl_n2).unwrap();
    fs::write(&p_code_n2, &code_n2).unwrap();

    let py = format!(
        r#"
import sys, json
sys.path.insert(0, 'dm/gfx/tools')
import shader_split as ss
ctl_std = open({p1:?}, 'rb').read()
code_vs = open({p2:?}, 'rb').read()
ctl_short = open({p3:?}, 'rb').read()
ctl_n2 = open({p4:?}, 'rb').read()
code_n2 = open({p5:?}, 'rb').read()
out = {{
    'k_std': ss.skey(ctl_std, code_vs),
    'sig_std': ss.shader_sig(ctl_std, code_vs).hex(),
    'len_std': ss.ctl_len(ctl_std),
    'rec_std': bytes(ss.package_record(ctl_std, code_vs)).hex(),
    'prob_std': ss.record_problem(ctl_std, code_vs),
    'k_short': ss.skey(ctl_short, code_vs),
    'len_short': ss.ctl_len(ctl_short),
    'k_n2': ss.skey(ctl_n2, code_n2),
    'sig_n2': ss.shader_sig(ctl_n2, code_n2).hex(),
    'kctl_n2': ss.key_ctl(ctl_n2).hex(),
}}
ss.KEY_SKIP = (0x770, 0x78)
out['k_skip'] = ss.skey(ctl_std, code_vs)
out['sig_skip'] = ss.shader_sig(ctl_std, code_vs).hex()
print(json.dumps(out))
"#,
        p1 = p_ctl_std,
        p2 = p_code_vs,
        p3 = p_ctl_short,
        p4 = p_ctl_n2,
        p5 = p_code_n2
    );
    let stdout = run_py(&py, &[]);
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();

    let no_skip = KeySkip::default();
    let skip = KeySkip::parse("0x770+0x78").unwrap();
    assert_eq!(
        skey(&ctl_std, &code_vs, no_skip),
        v["k_std"].as_str().unwrap()
    );
    assert_eq!(
        hex_bytes(&shader_sig(&ctl_std, &code_vs, no_skip)),
        v["sig_std"].as_str().unwrap()
    );
    assert_eq!(ctl_len(&ctl_std), v["len_std"].as_u64().unwrap() as usize);
    assert_eq!(
        hex_bytes(&package_record(&ctl_std, &code_vs)),
        v["rec_std"].as_str().unwrap()
    );
    assert!(record_problem(&ctl_std, &code_vs).is_none());
    assert!(v["prob_std"].is_null());

    assert_eq!(
        skey(&ctl_short, &code_vs, no_skip),
        v["k_short"].as_str().unwrap()
    );
    assert_eq!(
        ctl_len(&ctl_short),
        v["len_short"].as_u64().unwrap() as usize
    );

    assert_eq!(
        skey(&ctl_n2, &code_n2, no_skip),
        v["k_n2"].as_str().unwrap()
    );
    assert_eq!(
        hex_bytes(&shader_sig(&ctl_n2, &code_n2, no_skip)),
        v["sig_n2"].as_str().unwrap()
    );
    assert_eq!(
        hex_bytes(key_ctl(&ctl_n2, no_skip).as_ref()),
        v["kctl_n2"].as_str().unwrap()
    );

    assert_eq!(
        skey(&ctl_std, &code_vs, skip),
        v["k_skip"].as_str().unwrap()
    );
    assert_eq!(
        hex_bytes(&shader_sig(&ctl_std, &code_vs, skip)),
        v["sig_skip"].as_str().unwrap()
    );
}

#[test]
fn parity_core_formats_glslc_bnd2_heaps_rdhs_fzlc_viper_ue3_civbsf_nlg_vfs2() {
    let ctl_vs = make_ctl(0x880, 0x100, 0x01);
    let code_vs = make_gfx_code(1, 0x100, 0x02);
    let ctl_ps = make_ctl(0x880, 0x100, 0x03);
    let code_ps = make_gfx_code(5, 0x100, 0x04);
    let ctl_cs = make_ctl(0x880, 0x120, 0x05);
    let code_cs = make_cs_code(0x120, 0x06);

    let key_vs = skey(&ctl_vs, &code_vs, KeySkip::default());
    let key_ps = skey(&ctl_ps, &code_ps, KeySkip::default());
    let key_cs = skey(&ctl_cs, &code_cs, KeySkip::default());

    // 1. GLSLC single stage
    let glslc_vs = make_glslc_single(&ctl_vs, &code_vs);
    let got_glslc = glslc_shaders(&glslc_vs, "/test", true, &[], None, None).unwrap();
    assert_eq!(got_glslc.len(), 1);
    assert_eq!(got_glslc[0].stage, "vs");
    assert_eq!(
        skey(&got_glslc[0].ctl, &got_glslc[0].code, KeySkip::default()),
        key_vs
    );

    // 2. Heaps //BIN=<base64>#
    let b64 = base64::engine::general_purpose::STANDARD.encode(&glslc_vs);
    let heaps_doc = format!("void main() {{}}\n//BIN={b64}#\n");
    let got_heaps = heaps_shaders(heaps_doc.as_bytes(), "/shaders.cache.nx").unwrap();
    assert_eq!(got_heaps.len(), 1);
    assert_eq!(
        skey(&got_heaps[0].ctl, &got_heaps[0].code, KeySkip::default()),
        key_vs
    );

    // 3. Criterion BND2 (zlib compressed resource)
    let z_glslc = zlib_compress(&glslc_vs);
    let mut bnd2 = vec![0u8; 0x30 + 0x50 + z_glslc.len()];
    bnd2[..4].copy_from_slice(b"bnd2");
    bnd2[4..8].copy_from_slice(&3u32.to_le_bytes()); // ver 3
    bnd2[16..20].copy_from_slice(&1u32.to_le_bytes()); // cnt 1
    bnd2[20..24].copy_from_slice(&0x30u32.to_le_bytes()); // eoff
    bnd2[24..28].copy_from_slice(&0x80u32.to_le_bytes()); // datoff[0]
    bnd2[40..44].copy_from_slice(&1u32.to_le_bytes()); // flags = zlib
    bnd2[0x30 + 0x10..0x30 + 0x14].copy_from_slice(&(glslc_vs.len() as u32).to_le_bytes());
    bnd2[0x30 + 0x20..0x30 + 0x24].copy_from_slice(&(z_glslc.len() as u32).to_le_bytes());
    bnd2[0x30 + 0x30..0x30 + 0x34].copy_from_slice(&0u32.to_le_bytes());
    bnd2[0x80..].copy_from_slice(&z_glslc);
    let got_bnd2 = bnd2_shaders(&bnd2, "/SHADERS.BNDL").unwrap();
    assert_eq!(got_bnd2.len(), 1);
    assert_eq!(
        skey(&got_bnd2[0].ctl, &got_bnd2[0].code, KeySkip::default()),
        key_vs
    );

    // 4. REDengine 3 RDHS & FZLC
    let zstd_glslc = zstd::stream::encode_all(glslc_vs.as_slice(), 1).unwrap();
    let mut rdhs = Vec::new();
    rdhs.extend_from_slice(&0x1234_5678_9abc_def0u64.to_le_bytes());
    rdhs.push(1);
    rdhs.extend_from_slice(&(glslc_vs.len() as u32).to_le_bytes());
    rdhs.extend_from_slice(&(zstd_glslc.len() as u32).to_le_bytes());
    rdhs.extend_from_slice(&zstd_glslc);
    let idx_off = rdhs.len() as u64;
    rdhs.extend_from_slice(&idx_off.to_le_bytes());
    rdhs.extend_from_slice(b"RDHS");
    rdhs.extend_from_slice(&3u32.to_le_bytes());
    let rdhs_rf = RomFile::from_bytes(rdhs, "/shadernx.cache");
    let got_rdhs = rdhs_shaders(&rdhs_rf, "/shadernx.cache").unwrap();
    assert_eq!(got_rdhs.len(), 1);
    assert_eq!(
        skey(&got_rdhs[0].ctl, &got_rdhs[0].code, KeySkip::default()),
        key_vs
    );

    let mut fzlc = Vec::new();
    fzlc.extend_from_slice(b"FZLC");
    fzlc.extend_from_slice(&1u32.to_le_bytes());
    fzlc.extend_from_slice(&24u32.to_le_bytes());
    fzlc.extend_from_slice(&(zstd_glslc.len() as u32).to_le_bytes());
    fzlc.extend_from_slice(&(glslc_vs.len() as u32).to_le_bytes());
    fzlc.extend_from_slice(&0u32.to_le_bytes());
    fzlc.extend_from_slice(&zstd_glslc);
    let fzlc_rf = RomFile::from_bytes(fzlc, "/staticshadernx.cache");
    let got_fzlc = fzlc_shaders(&fzlc_rf, "/staticshadernx.cache").unwrap();
    assert_eq!(got_fzlc.len(), 1);
    assert_eq!(
        skey(&got_fzlc[0].ctl, &got_fzlc[0].code, KeySkip::default()),
        key_vs
    );

    // 5. Viper NVN2 binary
    let ctl_n2 = make_nvn2_ctl(0xd8, 0x80, 5);
    let code_n2 = vec![0x42; 0x80];
    let mut viper = Vec::new();
    viper.extend_from_slice(&GLSLC_MAGIC);
    viper.extend_from_slice(&(code_n2.len() as u32).to_le_bytes());
    viper.extend_from_slice(&(ctl_n2.len() as u32).to_le_bytes());
    viper.extend_from_slice(&[0u8; 12]);
    viper.extend_from_slice(&code_n2);
    viper.extend_from_slice(&ctl_n2);
    let got_viper = viper_shader(&viper, "/starfox.bin").unwrap().unwrap();
    assert_eq!(got_viper.len(), 1);
    assert_eq!(got_viper[0].stage, "cs");

    // 6. UE3 uncompressed record
    let mut ue3 = vec![0u8; 12];
    ue3[4..8].copy_from_slice(&(code_ps.len() as u32).to_le_bytes());
    ue3[8..12].copy_from_slice(&(ctl_ps.len() as u32).to_le_bytes());
    ue3.extend_from_slice(&code_ps);
    ue3.extend_from_slice(&ctl_ps);
    let got_ue3 = ue3_shaders(&ue3, "/GlobalShaderCache").unwrap();
    assert_eq!(got_ue3.len(), 1);
    assert_eq!(
        skey(&got_ue3[0].ctl, &got_ue3[0].code, KeySkip::default()),
        key_ps
    );

    // 7. CIVBSF rev 0x1218
    let mut civ = vec![0u8; 0x90 + 0x50 + 16 + 16 + code_cs.len() + ctl_cs.len()];
    let total_civ = civ.len() as u32;
    civ[..8].copy_from_slice(b"CIVBSF\0\0");
    civ[8..12].copy_from_slice(&0x1218u32.to_le_bytes());
    civ[12..16].copy_from_slice(&total_civ.to_le_bytes());
    civ[0x20..0x28].copy_from_slice(&0x90u64.to_le_bytes()); // table
    civ[0x68..0x6c].copy_from_slice(&1u32.to_le_bytes()); // count
    let desc_off = 0x90 + 0x50;
    let pay_off = desc_off + 16;
    let pay_len = 16 + code_cs.len() + ctl_cs.len();
    civ[0x90 + 8..0x90 + 16].copy_from_slice(&(desc_off as u64).to_le_bytes());
    civ[desc_off..desc_off + 8].copy_from_slice(&(pay_off as u64).to_le_bytes());
    civ[desc_off + 8..desc_off + 16].copy_from_slice(&(pay_len as u64).to_le_bytes());
    civ[pay_off..pay_off + 4].copy_from_slice(&0xff00_ff00u32.to_le_bytes());
    civ[pay_off + 4..pay_off + 8].copy_from_slice(&(code_cs.len() as u32).to_le_bytes());
    civ[pay_off + 8..pay_off + 12].copy_from_slice(&(ctl_cs.len() as u32).to_le_bytes());
    civ[pay_off + 16..pay_off + 16 + code_cs.len()].copy_from_slice(&code_cs);
    civ[pay_off + 16 + code_cs.len()..].copy_from_slice(&ctl_cs);
    let got_civ = civbsf_shaders(&civ, "/civ.bsf").unwrap();
    assert_eq!(got_civ.len(), 1);
    assert_eq!(
        skey(&got_civ[0].ctl, &got_civ[0].code, KeySkip::default()),
        key_cs
    );

    // 8. NLG rev 1 HSOG
    let mut hsog = vec![0u8; 128];
    hsog[..4].copy_from_slice(b"HSOG");
    hsog[8..12].copy_from_slice(&((code_vs.len() + code_ps.len()) as u32).to_le_bytes());
    hsog[12..16].copy_from_slice(&((ctl_vs.len() + ctl_ps.len()) as u32).to_le_bytes());
    hsog.extend_from_slice(&code_vs);
    hsog.extend_from_slice(&code_ps);
    hsog.extend_from_slice(&ctl_vs);
    hsog.extend_from_slice(&ctl_ps);
    let mut sh = Shaders::new(KeySkip::default(), None);
    nlg_hsog(&hsog, "/lm2#HSOG0@0x0", &mut sh).unwrap();
    assert_eq!(sh.uniq.len(), 2);
    assert!(sh.uniq.contains_key(&key_vs));
    assert!(sh.uniq.contains_key(&key_ps));

    // 9. VFS2 bitwise-NOT (mode 1)
    let inv_glslc: Vec<u8> = glslc_vs.iter().map(|&b| !b).collect();
    let mut vfs2 = Vec::new();
    vfs2.extend_from_slice(b"VFS2");
    vfs2.extend_from_slice(&0u32.to_le_bytes()); // ndir
    vfs2.extend_from_slice(&1u32.to_le_bytes()); // nfile
                                                 // 24-byte file rec: hash, idx, flags(1), dir_idx, off(0), sz
    vfs2.extend_from_slice(&0u32.to_le_bytes());
    vfs2.extend_from_slice(&0u32.to_le_bytes());
    vfs2.extend_from_slice(&1u32.to_le_bytes());
    vfs2.extend_from_slice(&0u32.to_le_bytes());
    vfs2.extend_from_slice(&0u32.to_le_bytes());
    vfs2.extend_from_slice(&(inv_glslc.len() as u32).to_le_bytes());
    vfs2.extend_from_slice(&0u32.to_le_bytes()); // names_off = 0
    vfs2.extend_from_slice(&inv_glslc);
    let got_vfs2 = vfs2_shaders(&vfs2, "/data.vfs").unwrap();
    assert_eq!(got_vfs2.len(), 1);
    assert_eq!(
        skey(&got_vfs2[0].ctl, &got_vfs2[0].code, KeySkip::default()),
        key_vs
    );

    // 10. Gust GZ & ungzip
    let mut gz_buf = Vec::new();
    gz_buf.extend_from_slice(&(z_glslc.len() as u32).to_le_bytes());
    gz_buf.extend_from_slice(&z_glslc);
    gz_buf.extend_from_slice(&0u32.to_le_bytes());
    assert_eq!(gust_gz(&gz_buf).unwrap(), glslc_vs);

    let mut gze = GzEncoder::new(Vec::new(), Compression::default());
    gze.write_all(&glslc_vs).unwrap();
    let gz_std = gze.finish().unwrap();
    assert_eq!(ungzip(&gz_std, "/test.gz").unwrap(), glslc_vs);
}

#[test]
fn parity_bnsh_bahs_ndsr_sarc_yaz0_nesting_and_nvn_dumps() {
    let ctl_vs = make_ctl(0x880, 0x100, 0x10);
    let code_vs = make_gfx_code(1, 0x100, 0x11);
    let key_vs = skey(&ctl_vs, &code_vs, KeySkip::default());

    // 1. Minimal BNSH
    let mut bnsh = vec![0u8; 0x100 + 0x40 + 0x50 + 0x20 + ctl_vs.len() + code_vs.len()];
    let bnsh_len = bnsh.len() as u32;
    bnsh[..8].copy_from_slice(b"BNSH\0\0\0\0");
    bnsh[0x1c..0x20].copy_from_slice(&bnsh_len.to_le_bytes());
    bnsh[0x60..0x64].copy_from_slice(b"grsc");
    bnsh[0x7c..0x80].copy_from_slice(&1u32.to_le_bytes()); // nvar = 1
    bnsh[0x80..0x88].copy_from_slice(&0x100u64.to_le_bytes()); // pvar = 0x100
    let prog = 0x140usize;
    let sc = 0x190usize;
    let pctl = 0x1b0usize;
    let pcode = pctl + ctl_vs.len();
    bnsh[0x100 + 0x10..0x100 + 0x18].copy_from_slice(&(prog as u64).to_le_bytes());
    bnsh[prog + 8..prog + 16].copy_from_slice(&(sc as u64).to_le_bytes()); // stage 0 (vs)
    bnsh[sc + 8..sc + 16].copy_from_slice(&(pctl as u64).to_le_bytes());
    bnsh[sc + 16..sc + 24].copy_from_slice(&(pcode as u64).to_le_bytes());
    bnsh[sc + 24..sc + 28].copy_from_slice(&(code_vs.len() as u32).to_le_bytes());
    bnsh[sc + 28..sc + 32].copy_from_slice(&(ctl_vs.len() as u32).to_le_bytes());
    bnsh[pctl..pctl + ctl_vs.len()].copy_from_slice(&ctl_vs);
    bnsh[pcode..pcode + code_vs.len()].copy_from_slice(&code_vs);

    let got_bnsh = bnsh_shaders(&bnsh, 0, "/test.bfsha").unwrap();
    assert_eq!(got_bnsh.len(), 1);
    assert_eq!(got_bnsh[0].stage, "vs");
    assert_eq!(
        skey(&got_bnsh[0].ctl, &got_bnsh[0].code, KeySkip::default()),
        key_vs
    );

    // 2. Wrap BNSH in Yaz0 (all literals) and SARC
    let mut yaz = Vec::new();
    yaz.extend_from_slice(b"Yaz0");
    yaz.extend_from_slice(&(bnsh.len() as u32).to_be_bytes());
    yaz.extend_from_slice(&[0u8; 8]);
    for chunk in bnsh.chunks(8) {
        yaz.push(0xff);
        yaz.extend_from_slice(chunk);
    }
    assert_eq!(yaz0(&yaz, "/test.szs").unwrap(), bnsh);

    // Build SARC containing `test.bfsha` (Yaz0-compressed BNSH)
    let hl = 0x14usize;
    let sfat_len = 12 + 16;
    let name_bytes = b"test.bfsha\0\0";
    let sfnt_len = 8 + name_bytes.len();
    let doff = (hl + sfat_len + sfnt_len + 15) & !15;
    let mut sarc = vec![0u8; doff + yaz.len()];
    let sarc_len = sarc.len() as u32;
    sarc[..4].copy_from_slice(b"SARC");
    sarc[4..6].copy_from_slice(&(hl as u16).to_le_bytes());
    sarc[6..8].copy_from_slice(&0xfeffu16.to_le_bytes());
    sarc[8..12].copy_from_slice(&sarc_len.to_le_bytes());
    sarc[12..16].copy_from_slice(&(doff as u32).to_le_bytes());
    sarc[hl..hl + 4].copy_from_slice(b"SFAT");
    sarc[hl + 4..hl + 6].copy_from_slice(&12u16.to_le_bytes());
    sarc[hl + 6..hl + 8].copy_from_slice(&1u16.to_le_bytes());
    sarc[hl + 12 + 4..hl + 12 + 8].copy_from_slice(&0x0100_0000u32.to_le_bytes()); // named at 0
    sarc[hl + 12 + 8..hl + 12 + 12].copy_from_slice(&0u32.to_le_bytes());
    sarc[hl + 12 + 12..hl + 12 + 16].copy_from_slice(&(yaz.len() as u32).to_le_bytes());
    let sfnt = hl + sfat_len;
    sarc[sfnt..sfnt + 4].copy_from_slice(b"SFNT");
    sarc[sfnt + 8..sfnt + 8 + name_bytes.len()].copy_from_slice(name_bytes);
    sarc[doff..].copy_from_slice(&yaz);

    let mems = sarc_members(&sarc, "/pack.sarc").unwrap();
    assert_eq!(mems.len(), 1);
    assert_eq!(mems[0].0, "test.bfsha");

    let ctx = ScanContext::new(
        EnvOverlay::default(),
        LogSink::in_memory(),
        CancelToken::new(),
    );
    let mut sh = Shaders::new(KeySkip::default(), None);
    scan_blob(&ctx, &sarc, "/pack.sarc", &mut sh, 0, None, None).unwrap();
    assert_eq!(sh.uniq.len(), 1);
    assert!(sh.uniq.contains_key(&key_vs));

    // 3. BAHS + NDSR quick sanity
    let mut bahs = vec![0u8; 0x1000];
    bahs[..4].copy_from_slice(b"BAHS");
    let region = 0x900usize;
    let rsz = 0x100usize;
    bahs[0x18..0x1c].copy_from_slice(&(rsz as u32).to_le_bytes());
    bahs[0x1c..0x20].copy_from_slice(&(region as u32).to_le_bytes());
    let entry_at = 0x40usize;
    let ctl_at = 0x80usize;
    bahs[entry_at..entry_at + 4].copy_from_slice(&0u32.to_le_bytes());
    bahs[entry_at + 4..entry_at + 8].copy_from_slice(&0u32.to_le_bytes());
    bahs[entry_at + 8..entry_at + 12].copy_from_slice(&(ctl_vs.len() as u32).to_le_bytes());
    bahs[entry_at + 12..entry_at + 16]
        .copy_from_slice(&((ctl_at as i32) - (entry_at as i32)).to_le_bytes());
    bahs[ctl_at..ctl_at + ctl_vs.len()].copy_from_slice(&ctl_vs);
    bahs[region..region + code_vs.len()].copy_from_slice(&code_vs);
    let mut bahs_var = std::collections::HashMap::new();
    let got_bahs = bahs_shaders(&bahs, "/agl.sharcb", &mut bahs_var).unwrap();
    assert_eq!(got_bahs.len(), 1);
    assert_eq!(
        skey(&got_bahs[0].ctl, &got_bahs[0].code, KeySkip::default()),
        key_vs
    );

    // NDSR with +0x14 start (Splatoon Raiders layout)
    let n2_ctl = make_nvn2_ctl(0xd8, 0x80, 5);
    let n2_code = vec![0x99; 0x80];
    let mut ndsr = vec![0u8; 0x200];
    ndsr[..4].copy_from_slice(b"NDSR");
    let c_at = 0x40usize;
    let k_at = 0x120usize;
    ndsr[0x14..0x18].copy_from_slice(&(c_at as u32).to_le_bytes());
    ndsr[0x18..0x1c].copy_from_slice(&(((n2_ctl.len() as u32) << 4) | 6).to_le_bytes());
    ndsr[0x1c..0x20].copy_from_slice(&(k_at as u32).to_le_bytes());
    ndsr[c_at..c_at + n2_ctl.len()].copy_from_slice(&n2_ctl);
    ndsr[k_at..k_at + n2_code.len()].copy_from_slice(&n2_code);
    let got_ndsr = ndsr_shaders(&ndsr, "/ndsr.pck", &mut bahs_var);
    assert_eq!(got_ndsr.len(), 1);
    assert_eq!(got_ndsr[0].stage, "cs");

    // 4. NVN dumps (valid + tampered key rejected)
    let tmp = TempDir::new().unwrap();
    fs::write(tmp.path().join(format!("{key_vs}.ctl")), &ctl_vs).unwrap();
    fs::write(tmp.path().join(format!("{key_vs}.code")), &code_vs).unwrap();
    fs::write(tmp.path().join("0000000000000000.ctl"), &ctl_vs).unwrap();
    fs::write(tmp.path().join("0000000000000000.code"), &code_vs).unwrap();
    let log = LogSink::in_memory();
    let dumps = nvn_dumps(tmp.path(), "/nvn_shdump", KeySkip::default(), &log);
    assert_eq!(dumps.len(), 1);
    assert_eq!(dumps[0].where_label, format!("/nvn_shdump/{key_vs}"));
}

#[test]
fn parity_zip_cryengine_backslash_and_viper_lz4_and_streaming_hits() {
    // Build a minimal ZIP with:
    //  1) CryEngine backslash local name vs forward-slash central directory name (stored)
    //  2) Viper 64 KiB LZ4-chunked member (compress_type=0, compress_size != file_size)
    let payload1 = b"hello cryengine!".to_vec();
    let payload2 = vec![0x5a; 2048];
    let lz4_blk = lz4_flex::block::compress(&payload2);
    let mut viper_body = Vec::new();
    viper_body.extend_from_slice(&(lz4_blk.len() as u32).to_le_bytes());
    viper_body.extend_from_slice(&lz4_blk);

    let mut zip = Vec::new();
    let local_name1 = b"config\\sub\\a.cfg";
    let cd_name1 = b"config/sub/a.cfg";
    let off1 = 0u32;
    zip.extend_from_slice(b"PK\x03\x04");
    zip.extend_from_slice(&20u16.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes()); // stored
    zip.extend_from_slice(&[0u8; 4]);
    zip.extend_from_slice(&crc32fast::hash(&payload1).to_le_bytes());
    zip.extend_from_slice(&(payload1.len() as u32).to_le_bytes());
    zip.extend_from_slice(&(payload1.len() as u32).to_le_bytes());
    zip.extend_from_slice(&(local_name1.len() as u16).to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(local_name1);
    zip.extend_from_slice(&payload1);

    let name2 = b"shader.bin";
    let off2 = zip.len() as u32;
    zip.extend_from_slice(b"PK\x03\x04");
    zip.extend_from_slice(&20u16.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes()); // method 0 with compress_size != file_size
    zip.extend_from_slice(&[0u8; 4]);
    zip.extend_from_slice(&crc32fast::hash(&payload2).to_le_bytes());
    zip.extend_from_slice(&(viper_body.len() as u32).to_le_bytes());
    zip.extend_from_slice(&(payload2.len() as u32).to_le_bytes());
    zip.extend_from_slice(&(name2.len() as u16).to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(name2);
    zip.extend_from_slice(&viper_body);

    let cd_off = zip.len() as u32;
    // CD entry 1
    zip.extend_from_slice(b"PK\x01\x02");
    zip.extend_from_slice(&[20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    zip.extend_from_slice(&crc32fast::hash(&payload1).to_le_bytes());
    zip.extend_from_slice(&(payload1.len() as u32).to_le_bytes());
    zip.extend_from_slice(&(payload1.len() as u32).to_le_bytes());
    zip.extend_from_slice(&(cd_name1.len() as u16).to_le_bytes());
    zip.extend_from_slice(&[0u8; 12]);
    zip.extend_from_slice(&off1.to_le_bytes());
    zip.extend_from_slice(cd_name1);

    // CD entry 2
    zip.extend_from_slice(b"PK\x01\x02");
    zip.extend_from_slice(&[20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    zip.extend_from_slice(&crc32fast::hash(&payload2).to_le_bytes());
    zip.extend_from_slice(&(viper_body.len() as u32).to_le_bytes());
    zip.extend_from_slice(&(payload2.len() as u32).to_le_bytes());
    zip.extend_from_slice(&(name2.len() as u16).to_le_bytes());
    zip.extend_from_slice(&[0u8; 12]);
    zip.extend_from_slice(&off2.to_le_bytes());
    zip.extend_from_slice(name2);

    let cd_size = (zip.len() as u32) - cd_off;
    zip.extend_from_slice(b"PK\x05\x06");
    zip.extend_from_slice(&[0u8; 4]);
    zip.extend_from_slice(&2u16.to_le_bytes());
    zip.extend_from_slice(&2u16.to_le_bytes());
    zip.extend_from_slice(&cd_size.to_le_bytes());
    zip.extend_from_slice(&cd_off.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());

    let rf = RomFile::from_bytes(zip, "/test.zip");
    let ents = zip_entries(&rf).unwrap();
    assert_eq!(ents.len(), 2);
    assert_eq!(zip_read_member(&rf, &ents[0]).unwrap(), payload1);
    assert_eq!(zip_read_member(&rf, &ents[1]).unwrap(), payload2);

    // Streaming scan_generic_hits across a buffer containing BNSH & GLSLC markers
    let mut big = vec![0u8; 64 * 1024];
    big[100..108].copy_from_slice(b"BNSH\0\0\0\0");
    big[4096..4100].copy_from_slice(&GLSLC_MAGIC);
    let rf_big = RomFile::from_bytes(big, "/big.bin");
    let hits = scan_generic_hits(&rf_big).unwrap().unwrap();
    assert_eq!(hits.bnsh, vec![100]);
    assert_eq!(hits.glslc, vec![4096]);
}

#[test]
fn parity_nro_collect_matches_python_byte_for_byte() {
    let tmp = TempDir::new().unwrap();
    let romfs_dir = tmp.path().join("romfs");
    let out_py = tmp.path().join("out_py");
    let out_rs = tmp.path().join("out_rs");
    fs::create_dir_all(romfs_dir.join(".nrr")).unwrap();

    let make_nro = |size: usize, tag: u8| -> Vec<u8> {
        let mut b = vec![0u8; size];
        b[0x10..0x14].copy_from_slice(b"NRO0");
        b[0x18..0x1c].copy_from_slice(&(size as u32).to_le_bytes());
        b[0x40] = tag;
        b
    };
    let nro1 = make_nro(0x200, 0x11);
    let nro2 = make_nro(0x280, 0x22);
    let h1: [u8; 32] = Sha256::digest(&nro1).into();
    let h2: [u8; 32] = Sha256::digest(&nro2).into();

    fs::write(romfs_dir.join("loose.nro"), &nro1).unwrap();
    let z2 = zstd::stream::encode_all(nro2.as_slice(), 1).unwrap();
    let mut pack = vec![0x55; 0x30];
    pack.extend_from_slice(&z2);
    fs::write(romfs_dir.join("bundle.bin"), &pack).unwrap();

    let mut nrr = vec![0u8; 0x360 + 64];
    nrr[..4].copy_from_slice(b"NRR0");
    nrr[0x340..0x344].copy_from_slice(&0x360u32.to_le_bytes());
    nrr[0x344..0x348].copy_from_slice(&2u32.to_le_bytes());
    nrr[0x360..0x380].copy_from_slice(&h1);
    nrr[0x380..0x3a0].copy_from_slice(&h2);
    fs::write(romfs_dir.join(".nrr/main.nrr"), &nrr).unwrap();

    let root = repo_root();
    let status = Command::new("python3")
        .arg(root.join("dm/tools/nro_collect.py"))
        .arg(&romfs_dir)
        .arg(&out_py)
        .env("DM_NRO_COLLECT_J", "1")
        .current_dir(&root)
        .status()
        .expect("run python nro_collect.py");
    assert!(status.success(), "python nro_collect.py failed");

    let env = EnvOverlay::default();
    let log = LogSink::in_memory();
    let cancel = CancelToken::new();
    let summary = collect_nros(
        &romfs_dir.to_string_lossy(),
        &out_rs,
        None,
        None,
        &env,
        &log,
        &cancel,
    )
    .unwrap();
    assert_eq!(summary.found, 2);
    assert_eq!(summary.wanted, 2);

    assert_eq!(
        fs::read(out_py.join("nro.tsv")).unwrap(),
        fs::read(out_rs.join("nro.tsv")).unwrap()
    );
    assert_eq!(
        fs::read(out_py.join("nro0.nro")).unwrap(),
        fs::read(out_rs.join("nro0.nro")).unwrap()
    );
    assert_eq!(
        fs::read(out_py.join("nro1.nro")).unwrap(),
        fs::read(out_rs.join("nro1.nro")).unwrap()
    );

    // Also verify scan_single_file on a loose gzip-wrapped GLSLC file in a RomFS folder.
    let ctl = make_ctl(0x880, 0x100, 0x77);
    let code = make_gfx_code(1, 0x100, 0x88);
    let glslc = make_glslc_single(&ctl, &code);
    let mut gze = GzEncoder::new(Vec::new(), Compression::default());
    gze.write_all(&glslc).unwrap();
    fs::write(romfs_dir.join("Shaders.arc.gz"), gze.finish().unwrap()).unwrap();

    let romfs = RomFs::open(&romfs_dir.to_string_lossy(), &env).unwrap();
    let ctx = ScanContext::new(env, LogSink::in_memory(), CancelToken::new());
    let res = scan_single_file(&ctx, &romfs, "Shaders.arc.gz");
    assert_eq!(res.shaders.uniq.len(), 1);
    assert!(res
        .shaders
        .uniq
        .contains_key(&skey(&ctl, &code, KeySkip::default())));
}
