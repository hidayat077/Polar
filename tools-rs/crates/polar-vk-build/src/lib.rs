//! Android Vulkan shader library builder, delta updates, FFI translator/validator bridges,
//! and chain/lock/ABI tooling (port of `dm/gfx/tools/vk_android_build.py` and companion modules).

#![deny(clippy::unwrap_used, clippy::expect_used, unsafe_op_in_unsafe_fn)]

pub mod abi;
pub mod ampere;
pub mod borrowed;
pub mod build;
pub mod caps;
pub mod chain;
pub mod delta;
pub mod facts;
pub mod ffi;
pub mod layer;
pub mod ondevice_audit;
pub mod reflect;
pub mod results;
pub mod sample;
pub mod seed;
pub mod tool_lock;
pub mod xlate_tree;

pub use abi::{AbiValue, DmshAbi, VkAbi};
pub use build::{check_library, run_cli, WorkersLimit, XlateGate};
pub use delta::{Manifest, VkLibrary};
pub use ffi::{
    SpirvValLib, SpirvValSession, SpirvValidator, ValidateMode, XlateDone, XlateLib, XlateRunner,
    ENV_VK_VALIDATE, FAST_VAL_ID, OFF_VAL_ID,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::thread;
    use std::time::Duration;

    use polar_core::CancelToken;
    use polar_shader_split::key::KeySkip;
    use sha2::{Digest, Sha256};

    fn make_nvn2_ctl(tag: &[u8]) -> Vec<u8> {
        let mut c = vec![0u8; 0x60];
        c[0..4].copy_from_slice(&[0x34, 0x12, 0x76, 0x98]);
        c[4..8].copy_from_slice(&[0xc9, 0, 0, 0]);
        c[0x30..0x34].copy_from_slice(&0xd8u32.to_le_bytes());
        let n = tag.len().min(8);
        c[0x50..0x50 + n].copy_from_slice(&tag[..n]);
        for b in &mut c[0x50 + n..0x58] {
            *b = b'.';
        }
        c
    }

    fn make_record(tag: &[u8]) -> (Vec<u8>, String) {
        let mut code = vec![b'-'; 0x44];
        code[0..4].copy_from_slice(&[0x78, 0x56, 0x34, 0x12]);
        let n = tag.len().min(0x40);
        code[4..4 + n].copy_from_slice(&tag[..n]);
        let ctl = make_nvn2_ctl(tag);
        let mut rec = vec![0u8; 0x38 + code.len() + ctl.len()];
        rec[0..8].copy_from_slice(b"BTCDBTCD");
        rec[0x28..0x2c].copy_from_slice(&(ctl.len() as u32).to_le_bytes());
        rec[0x2c..0x30].copy_from_slice(&(code.len() as u32).to_le_bytes());
        rec[0x38..0x38 + code.len()].copy_from_slice(&code);
        rec[0x38 + code.len()..].copy_from_slice(&ctl);

        let mut h = Sha256::new();
        h.update(&ctl[..0x30]);
        h.update([0u8; 4]);
        h.update(&ctl[0x34..0x48]);
        h.update(&code);
        let key = borrowed::hex_lower(&h.finalize()[..8]);
        (rec, key)
    }

    #[test]
    fn locate_handles_exact_shifted_missing_and_empty_records() {
        let (ra, ka) = make_record(b"a");
        let (rb, kb) = make_record(b"b");
        let (rc, kc) = make_record(b"c");
        let (rd, _kd) = make_record(b"d");
        let empty = polar_shader_split::key::EMPTY_RECORD.to_vec();

        assert_eq!(
            borrowed::record_key(&ra, KeySkip::default()),
            Some(ka.clone())
        );
        assert_eq!(borrowed::record_key(&empty, KeySkip::default()), None);
        assert_eq!(borrowed::record_key(&ra[..0x50], KeySkip::default()), None);

        let files: BTreeMap<String, Vec<Vec<u8>>> = BTreeMap::from([
            (
                "ps_x.bin".to_owned(),
                vec![empty.clone(), rd, empty.clone(), rb],
            ),
            ("ps_y.bin".to_owned(), vec![empty, ra]),
        ]);
        let counts: BTreeMap<String, usize> =
            files.iter().map(|(k, v)| (k.clone(), v.len())).collect();
        let loc: BTreeMap<String, (String, usize)> = BTreeMap::from([
            (ka.clone(), ("ps_x.bin".to_owned(), 0)),
            (kb.clone(), ("ps_x.bin".to_owned(), 1)),
            (kc.clone(), ("ps_x.bin".to_owned(), 2)),
        ]);
        let keys = vec![ka.clone(), kb.clone(), kc.clone()];
        let (found, bad) = borrowed::locate(
            &keys,
            &loc,
            &counts,
            |n, j| Ok(files[n][j].clone()),
            KeySkip::default(),
        )
        .expect("locate");
        assert_eq!(found.get(&ka), Some(&("ps_y.bin".to_owned(), 1)));
        assert_eq!(found.get(&kb), Some(&("ps_x.bin".to_owned(), 3)));
        assert_eq!(bad.len(), 1);
        assert!(bad[0].contains(&kc));
        let _ = rc;
    }

    #[test]
    fn pack_file_streams_and_preads_accurately() {
        let (ra, _) = make_record(b"a\r\n\x1ab");
        let (rb, _) = make_record(b"c\x1a\r\nd");
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path().join("ps_x.bin");
        let mut blob = ra.clone();
        blob.extend_from_slice(&rb);
        fs::write(&p, &blob).expect("write");
        let pf = borrowed::PackFile::open(&p).expect("open");
        assert_eq!(pf.record_count(), 2);
        assert_eq!(pf.read_record(0).expect("rec 0"), ra);
        assert_eq!(pf.read_record(1).expect("rec 1"), rb);
    }

    #[test]
    fn workers_limit_polls_and_clamps_live_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wf = dir.path().join("workers.txt");
        fs::write(&wf, "2\n").expect("write");
        let wl = WorkersLimit::new(4, Some(wf.clone()));
        assert_eq!(wl.active_limit(), 2);

        // Immediately updating before 1s interval keeps cached limit (throttled <= 1x/sec).
        fs::write(&wf, "99\n").expect("write");
        assert_eq!(wl.active_limit(), 2);

        // Wait past 1s and verify clamped update.
        thread::sleep(Duration::from_millis(1050));
        assert_eq!(wl.active_limit(), 4);

        // Unset file always returns max_workers.
        let wl_none = WorkersLimit::new(6, None);
        assert_eq!(wl_none.active_limit(), 6);
    }

    #[test]
    fn xlate_gate_respects_permits_and_cancellation() {
        let gate = XlateGate::new(1);
        let cancel = CancelToken::new();
        let p1 = gate.acquire(&cancel).expect("first permit");
        cancel.cancel();
        let err = gate.acquire(&cancel).err().expect("cancelled");
        assert!(err.is_interrupted());
        drop(p1);
        let cancel2 = CancelToken::new();
        let _p2 = gate.acquire(&cancel2).expect("released permit");
    }

    #[test]
    fn results_round_trip_and_cut_detection() {
        let repo = chain::default_repo_root();
        let vk = VkAbi::load(repo.join("dm/gfx/nvn/dmsh_abi_vk.h")).expect("vk abi");
        let dir = tempfile::tempdir().expect("tempdir");
        let key = "00000000000000aa";
        let m0 = [0x03u8, 0x02, 0x23, 0x07].repeat(8);
        let m1 = [0x03u8, 0x02, 0x23, 0x07].repeat(3);
        let mods = vec![
            (0u8, m0.len() as u32, m0.as_slice(), 0u8),
            (1u8, m1.len() as u32, m1.as_slice(), 0u8),
        ];
        results::write_result(
            dir.path(),
            "vk0",
            "in0",
            false,
            "val0",
            key,
            "ps",
            "ok",
            "",
            Some("{\"stage\":\"ps\"}"),
            None,
            &mods,
            Some(&[2, 0]),
            true,
        )
        .expect("write");

        let p = results::result_path(dir.path(), key);
        let (h_opt, cut) = results::result_file(&p, "vk0", "in0", false, "val0");
        assert!(!cut);
        let h = h_opt.expect("head");
        assert_eq!(h.ps_inputs, Some(vec![0, 2]));

        // Cache isolation across validation modes (`Full` vs `Fast` vs `Off`):
        // a `.r` stamped with one `val_id` must be rejected by other validation modes.
        let (h_fast, cut_fast) = results::result_file(&p, "vk0", "in0", false, FAST_VAL_ID);
        assert!(h_fast.is_none() && !cut_fast);
        let (h_off, cut_off) = results::result_file(&p, "vk0", "in0", false, OFF_VAL_ID);
        assert!(h_off.is_none() && !cut_off);
        let r = results::read_result(dir.path(), key, false, &vk).expect("read");
        assert_eq!(r.modules.len(), 2);
        assert_eq!(r.modules[0].stored.read_bytes().expect("m0"), m0);
        assert_eq!(r.modules[1].stored.read_bytes().expect("m1"), m1);

        // Truncate -> cut detected
        let len = fs::metadata(&p).expect("stat").len();
        let f = fs::OpenOptions::new().write(true).open(&p).expect("open");
        f.set_len(len - 5).expect("trunc");
        let (h2, cut2) = results::result_file(&p, "vk0", "in0", false, "val0");
        assert!(h2.is_none() && cut2);
        assert!(matches!(
            results::read_result(dir.path(), key, false, &vk),
            Err(results::ReadResultError::Cut(_))
        ));
    }

    #[test]
    fn decode_tex_ubo_and_c2_array_match_python() {
        let repo = chain::default_repo_root();
        let abi = DmshAbi::load(repo.join("dm/gfx/nvn/dmsh_abi.h")).expect("abi");
        // Type 3 constant sampler: fp_t_cb65538_3041005C
        assert_eq!(
            borrowed::const_sampler("fp_t_cb65538_3041005C"),
            Some(0x104)
        );
        // UBO tex type 0: fp_t_cb7_2A -> slot 4, byte off 0xA8
        assert_eq!(
            borrowed::decode_ubo_tex("fp_t_cb7_2A"),
            Some((
                (4, 0xA8),
                borrowed::UboSampler::UboSlot {
                    slot: 4,
                    byte_off: 0xA8
                }
            ))
        );
        // c2_array type 0: fp_t2das_cb2_0
        assert_eq!(
            borrowed::c2_array("fp_t2das_cb2_0", "array<texture2d_array<float>, 8>"),
            Some((0, None))
        );
        // c2_array type 1: fp_t2d_cb196610_10570000 -> off 0, soff 0x570
        assert_eq!(
            borrowed::c2_array("fp_t2d_cb196610_10570000", "array<texture2d<float>, 128>"),
            Some((0, Some(0x570)))
        );
        // Separate texture slot 0 at c2 byte 0x168 (word 0x5A)
        let d = borrowed::decode_tex("fp_t2d_cb2_5A", &abi);
        assert_eq!(d, Some((Some(128), None, 0)));
    }

    #[test]
    fn build_keys_includes_paired_pixel_shaders() {
        let want = BTreeSet::from(["vs0".to_owned()]);
        let locs = BTreeSet::from(["vs0".to_owned(), "ps0".to_owned(), "ps1".to_owned()]);
        let pairs = BTreeMap::from([(
            "vs0".to_owned(),
            BTreeSet::from(["ps0".to_owned(), "ps_missing".to_owned()]),
        )]);
        assert_eq!(
            borrowed::build_keys(&want, &locs, &pairs),
            vec!["ps0".to_owned(), "vs0".to_owned()]
        );
    }

    #[test]
    fn write_index_json_matches_format_index_json() {
        let entries = vec![
            (
                "00000000000000aa".to_owned(),
                "{\"stage\":\"ps\"}".to_owned(),
            ),
            (
                "00000000000000bb".to_owned(),
                "{\"stage\":\"vs\",\"flags\":2}".to_owned(),
            ),
        ];
        let expected = reflect::format_index_json("c1", "v1", "g1", "i1", &entries);
        let mut streamed = Vec::new();
        reflect::write_index_json(&mut streamed, "c1", "v1", "g1", "i1", |ew| {
            for (k, v) in &entries {
                ew.write_entry(k, v)?;
            }
            Ok(())
        })
        .expect("stream index");
        assert_eq!(String::from_utf8(streamed).expect("utf8"), expected);
    }
}
