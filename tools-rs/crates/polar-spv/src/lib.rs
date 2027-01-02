//! Polar SPIR-V binary IR, reflection, flat prepass, and Vulkan rewrite passes.
//!
//! Full Rust port of `dm/gfx/tools/vk_android_spv.py` and `dm/gfx/tools/dmsh_spv.c` using a flat
//! `Vec<u32>` + `InsSpan` representation and reusable per-thread scratch buffers (`SpvScratch`).

#![deny(clippy::unwrap_used, clippy::expect_used, unsafe_op_in_unsafe_fn)]

pub mod consts;
pub mod error;
pub mod ir;
pub mod passes;
pub mod prepass;
pub mod reflect;
pub mod scratch;
pub mod verify;

pub use consts::*;
pub use error::{SpvError, SpvResult};
pub use ir::{
    lit_string, op_word, spv_str_eq, string_at, FxBuildHasher, FxHashMap, FxHashSet, FxHasher,
    InsSpan, OrderedMap, SpvModule,
};
pub use passes::{
    alpha_test, buffer_block_to_storage, buffer_textures_split, cache_raw_loads, dual_source,
    ensure_glsl, first_block_insert_point, formatless_storage_caps, gl_depth,
    has_shuffle_lds_candidate, hmma_helper, hmma_lds, init_outputs, input_builtin,
    loop_pool_search, lower_image_offsets, lower_sample_offsets, maybe_ids, nonuniform_arrays,
    per_primitive_inputs, precise_minmax, private_viewport_index, private_viewport_mask,
    promote_locals, promote_pool_storage, query_image_loads, remap_operands_map, retype_outputs,
    safe_inversesqrt, scale_identity, shuffle_lds, simplify_helpers, strip_unused_caps, tess_mode,
    tf_capture, txq_extra_components, vec4_const, BlockValues, HmmaHelper, TfStream,
};
pub use prepass::{
    integer_only_inputs_bytes, prepass_bytes, prepass_words, promote_locals_flat, PrepassResult,
    PrepassWordsResult, PromoteFlatOutcome,
};
pub use reflect::{
    block_rows, builtin_var, capability_names, const_written_outputs, find_function_by_name,
    functions_named, img_usage, int_outputs, integer_only_inputs, io, resources, subgroup_used,
    workgroup_bytes, ImageDimInfo, ResourceInfo,
};
pub use scratch::{CfgEdge, DomScratch, DomTree, SpvScratch};
pub use verify::{verify_fast, verify_fast_with_scratch, VerifyScratch};

#[cfg(test)]
mod tests {
    use super::*;

    fn pack_spv(bound: u32, ins: &[&[u32]]) -> Vec<u8> {
        let mut words = vec![MAGIC, 0x0001_0300, 0, bound, 0];
        for x in ins {
            words.extend_from_slice(x);
        }
        let mut out = Vec::with_capacity(words.len() * 4);
        for w in words {
            out.extend_from_slice(&w.to_le_bytes());
        }
        out
    }

    #[test]
    fn rejects_malformed_and_truncated_modules() {
        assert!(SpvModule::from_bytes(&[]).is_err());
        assert!(SpvModule::from_bytes(&[0u8; 19]).is_err());
        assert!(SpvModule::from_bytes(&[0u8; 20]).is_err()); // bad magic
        assert!(SpvModule::from_bytes(&[0u8; 21]).is_err()); // unaligned

        // Truncated instruction claiming length 10
        let bad = pack_spv(5, &[&[op_word(10, OP_CAPABILITY), 1]]);
        assert!(SpvModule::from_bytes(&bad).is_err());

        // Zero-length instruction
        let bad0 = pack_spv(5, &[&[OP_CAPABILITY]]);
        assert!(SpvModule::from_bytes(&bad0).is_err());

        let mut scratch = SpvScratch::new();
        assert!(prepass_bytes(&bad, true, &mut scratch).is_none());
        assert!(integer_only_inputs_bytes(&bad, &mut scratch).is_none());
    }

    #[test]
    fn large_bound_falls_back_cleanly() {
        let main_s = lit_string("main");
        let mut ep = vec![op_word(3 + main_s.len(), OP_ENTRY_POINT), 5, 1];
        ep.extend_from_slice(&main_s);
        let raw = pack_spv(
            SPV_MAX_FAST_BOUND + 100,
            &[
                &[op_word(2, OP_CAPABILITY), 1],
                &[op_word(2, OP_CAPABILITY), CAP_FLOAT64],
                &[op_word(3, OP_MEMORY_MODEL), 0, 1],
                &ep,
                &[op_word(2, OP_TYPE_VOID), 2],
                &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
                &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
                &[op_word(2, OP_LABEL), 4],
                &[op_word(1, OP_RETURN)],
                &[op_word(1, OP_FUNCTION_END)],
            ],
        );

        let mut scratch = SpvScratch::new();
        // Fast paths refuse bound > SPV_MAX_FAST_BOUND and return None cleanly.
        assert!(prepass_bytes(&raw, true, &mut scratch).is_none());
        assert!(integer_only_inputs_bytes(&raw, &mut scratch).is_none());

        // General SpvModule path handles it without panic.
        let mut m = SpvModule::from_bytes(&raw).expect("valid module");
        assert_eq!(strip_unused_caps(&mut m), vec!["Float64"]);
        assert!(integer_only_inputs(&m).is_empty());
        assert!(promote_locals(&mut m, &mut scratch).is_ok());

        // Also test bound > SPV_MAX_BOUND (triggers sparse fallback in promote_locals).
        let huge = pack_spv(
            SPV_MAX_BOUND + 10,
            &[
                &[op_word(2, OP_CAPABILITY), 1],
                &[op_word(3, OP_MEMORY_MODEL), 0, 1],
                &ep,
                &[op_word(2, OP_TYPE_VOID), 2],
                &[op_word(3, OP_TYPE_FUNCTION), 3, 2],
                &[op_word(4, OP_TYPE_INT), 4, 32, 0],
                &[op_word(4, OP_TYPE_POINTER), 5, SC_FUNCTION, 4],
                &[op_word(5, OP_FUNCTION), 2, 1, 0, 3],
                &[op_word(2, OP_LABEL), 6],
                &[op_word(4, OP_VARIABLE), 5, 7, SC_FUNCTION],
                &[op_word(1, OP_RETURN)],
                &[op_word(1, OP_FUNCTION_END)],
            ],
        );
        let mut m2 = SpvModule::from_bytes(&huge).expect("valid huge-bound module");
        assert!(promote_locals(&mut m2, &mut scratch).is_ok());
        assert!(!m2.vars.contains_key(&7));
    }

    #[test]
    fn dominance_matches_set_fixed_point_on_3000_random_graphs() {
        // Matches dm/tools/tests/test_vk_android_abi.py::Dominance::test_same_as_set_fixed_point
        let mut seed: u64 = 0x517c_c1b7_2722_0a95;
        let mut next_u64 = || -> u64 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        let mut dom = DomTree::default();
        let mut scratch = DomScratch::default();

        for _ in 0..3000 {
            let n = (next_u64() % 10) as usize + 1;
            let nedges = (next_u64() % (3 * n as u64 + 1)) as usize;
            let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
            let mut edges: Vec<CfgEdge> = Vec::with_capacity(nedges);
            for _ in 0..nedges {
                let from = (next_u64() as usize) % n;
                let to = (next_u64() as usize) % n;
                if !preds[to].contains(&from) {
                    preds[to].push(from);
                    edges.push(CfgEdge {
                        from: from as u32,
                        to: to as u32,
                    });
                }
            }

            // Reference set fixed point (bitmask over n <= 10 blocks)
            let all_mask: u16 = (1u16 << n) - 1;
            let mut dom_sets = vec![all_mask; n];
            dom_sets[0] = 1;
            let mut chg = true;
            while chg {
                chg = false;
                for b in 1..n {
                    let d = if preds[b].is_empty() {
                        1u16 << b
                    } else {
                        let mut inter = all_mask;
                        for &p in &preds[b] {
                            inter &= dom_sets[p];
                        }
                        inter | (1u16 << b)
                    };
                    if d != dom_sets[b] {
                        dom_sets[b] = d;
                        chg = true;
                    }
                }
            }

            scratch.build(&mut dom, n as u32, &edges);
            for a in 0..n {
                for (b, &dom_mask) in dom_sets.iter().enumerate().take(n) {
                    let want = ((dom_mask >> a) & 1) != 0;
                    let got = dom.dominates(a as u32, b as u32);
                    assert_eq!(got, want, "n={n} a={a} b={b} preds={preds:?}");
                }
            }
        }
    }
}
