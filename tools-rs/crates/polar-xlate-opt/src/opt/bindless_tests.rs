// SPDX-License-Identifier: MIT
//! Unit tests for WU-7.6.2 (`BindlessElimination` and `BindlessToArray`) covering all 24
//! `nxnative:` invariants (`NX-109`..`NX-132`).

use polar_xlate_emit::ResourceManager;
use polar_xlate_ir::{
    GpuAccessor, Instruction, IrArena, OperandId, SamplerType, SetBindingPair, ShaderLogger,
    ShaderStage, StorageKind, TextureFlags, TextureFormat, TextureHandle, TextureHandleType,
};

use crate::opt::{bindless_array, bindless_elim};

struct BindlessTestGpu {
    separate_sampler: bool,
    pool_tex_len: i32,
    pool_samp_len: i32,
    buf_tex_len: i32,
    c0_layout: Option<Vec<i32>>,
    sampler_type_override: Option<SamplerType>,
    registered: Vec<(i32, i32)>,
    logs: Vec<String>,
    next_binding: i32,
}

impl Default for BindlessTestGpu {
    fn default() -> Self {
        Self {
            separate_sampler: true,
            pool_tex_len: 1024,
            pool_samp_len: 256,
            buf_tex_len: 128,
            c0_layout: None,
            sampler_type_override: None,
            registered: Vec::new(),
            logs: Vec::new(),
            next_binding: 10,
        }
    }
}

impl ShaderLogger for BindlessTestGpu {
    fn log(&mut self, message: &str) {
        self.logs.push(message.to_owned());
    }
}

impl GpuAccessor for BindlessTestGpu {
    fn get_code_bytes(&self, _address: u64) -> &[u8] {
        &[]
    }

    fn create_constant_buffer_binding(&mut self, index: i32) -> SetBindingPair {
        SetBindingPair::new(0, index)
    }

    fn create_storage_buffer_binding(&mut self, index: i32) -> SetBindingPair {
        SetBindingPair::new(1, index)
    }

    fn create_texture_binding(&mut self, _index: i32, _is_buffer: bool) -> SetBindingPair {
        let b = self.next_binding;
        self.next_binding += 1;
        SetBindingPair::new(2, b)
    }

    fn create_image_binding(&mut self, _index: i32, _is_buffer: bool) -> SetBindingPair {
        let b = self.next_binding;
        self.next_binding += 1;
        SetBindingPair::new(3, b)
    }

    fn query_sampler_array_length_from_pool(&self) -> i32 {
        self.pool_samp_len
    }

    fn query_texture_array_length_from_buffer(&self, _slot: i32) -> i32 {
        self.buf_tex_len
    }

    fn query_texture_array_length_from_pool(&self) -> i32 {
        self.pool_tex_len
    }

    fn query_host_supports_separate_sampler(&self) -> bool {
        self.separate_sampler
    }

    fn query_ampere_compute_c0_layout(&self) -> Option<&[i32]> {
        self.c0_layout.as_deref()
    }

    fn query_sampler_type(&mut self, _handle: i32, _cbuf_slot: i32) -> SamplerType {
        self.sampler_type_override
            .unwrap_or(SamplerType::TEXTURE_2D)
    }

    fn register_texture(&mut self, handle: i32, cbuf_slot: i32) {
        self.registered.push((handle, cbuf_slot));
    }
}

#[test]
fn bindless_elim_star_fox_sampler_first_or_and_static_patterns_nx126() {
    let mut arena = IrArena::new();
    let blk = arena.alloc_block(0);
    let mut rm = ResourceManager::new(ShaderStage::Fragment, None);
    let mut gpu = BindlessTestGpu::default();

    // Star Fox (NX-126): sampler word in c[2][0x568] (word 0x15a) ORed BEFORE texture word c[2][0x20] (word 0x8).
    let samp_cbuf = arena.cbuf(2, 0x568 / 4);
    let tex_cbuf = arena.cbuf(2, 0x20 / 4);
    let combined = arena.local();
    let or_op = arena.alloc_op(Instruction::BITWISE_OR, combined, &[samp_cbuf, tex_cbuf]);
    arena.push_back(blk, or_op);

    let u = arena.const_f32(0.5);
    let v = arena.const_f32(0.5);
    let dst = arena.local();
    let tex_op = arena.alloc_texture_op(
        Instruction::TEXTURE_SAMPLE,
        SamplerType::TEXTURE_2D,
        TextureFormat::Unknown,
        TextureFlags::BINDLESS,
        0,
        0,
        0,
        &[dst],
        &[combined, u, v],
    );
    arena.push_back(blk, tex_op);

    assert!(bindless_elim::run_pass(&mut arena, blk, &mut rm, &mut gpu, false).is_ok());

    let meta = arena.op(tex_op).and_then(|o| o.texture.as_deref());
    assert!(meta.is_some_and(|m| !m.flags.intersects(TextureFlags::BINDLESS)));
    // Handle source was stripped from tex_op.
    assert_eq!(arena.op(tex_op).map(|o| o.sources.len()), Some(2));

    let expected_handle = TextureHandle::pack_offsets(
        0x20 / 4,
        0x568 / 4,
        TextureHandleType::SeparateSamplerHandle,
    );
    let expected_slots = TextureHandle::pack_slots(2, 2);
    assert_eq!(gpu.registered, vec![(expected_handle, expected_slots)]);
}

#[test]
fn bindless_elim_loop_phi_and_constant_sampler_nx127_nx128() {
    // MHRise loop-phi handle: outer phi -> inner loop phi -> two identical `c[2][0x20] | (5 << 20)`.
    let mut arena = IrArena::new();
    let b0 = arena.alloc_block(0);
    let b1 = arena.alloc_block(1);
    let b2 = arena.alloc_block(2);
    let mut rm = ResourceManager::new(ShaderStage::Fragment, None);
    let mut gpu = BindlessTestGpu::default();

    let tex_a = arena.cbuf(2, 0x20 / 4);
    let samp_a = arena.const_i32(5 << 20);
    let h_a = arena.local();
    let n = arena.alloc_op(Instruction::BITWISE_OR, h_a, &[tex_a, samp_a]);
    arena.push_back(b0, n);

    let tex_b = arena.cbuf(2, 0x20 / 4);
    let samp_b = arena.const_i32(5 << 20);
    let h_b = arena.local();
    let n = arena.alloc_op(Instruction::BITWISE_OR, h_b, &[tex_b, samp_b]);
    arena.push_back(b1, n);

    let inner_dst = arena.local();
    let inner_phi = arena.alloc_phi(b1, inner_dst);
    arena.phi_add_source(inner_phi, b0, h_a);
    arena.phi_add_source(inner_phi, b1, inner_dst);
    arena.push_front(b1, inner_phi);

    let outer_dst = arena.local();
    let outer_phi = arena.alloc_phi(b2, outer_dst);
    arena.phi_add_source(outer_phi, b1, inner_dst);
    arena.phi_add_source(outer_phi, b0, h_b);
    arena.push_front(b2, outer_phi);

    let u = arena.const_f32(0.25);
    let v = arena.const_f32(0.75);
    let out = arena.local();
    let tex_op = arena.alloc_texture_op(
        Instruction::TEXTURE_SAMPLE,
        SamplerType::TEXTURE_2D,
        TextureFormat::Unknown,
        TextureFlags::BINDLESS,
        0,
        0,
        0,
        &[out],
        &[outer_dst, u, v],
    );
    arena.push_back(b2, tex_op);

    assert!(bindless_elim::run_pass(&mut arena, b2, &mut rm, &mut gpu, false).is_ok());
    assert!(arena
        .op(tex_op)
        .and_then(|o| o.texture.as_deref())
        .is_some_and(|m| !m.flags.intersects(TextureFlags::BINDLESS)));
    let expected = TextureHandle::pack_offsets(
        0x20 / 4,
        5,
        TextureHandleType::SeparateConstantSamplerHandle,
    );
    assert_eq!(
        gpu.registered,
        vec![(expected, TextureHandle::pack_slots(2, 0))]
    );
}

#[test]
fn bindless_elim_defer_several_shape_filter_and_c3_or_nx114_to_nx122() {
    let mut arena = IrArena::new();
    let b0 = arena.alloc_block(0);
    let b1 = arena.alloc_block(1);
    let b2 = arena.alloc_block(2);
    let mut rm = ResourceManager::new(ShaderStage::Fragment, None);
    let mut gpu = BindlessTestGpu::default();

    let u = arena.const_f32(0.1);
    let v = arena.const_f32(0.2);
    let layer = arena.const_i32(0);

    // Static read 1 registers c[2][0x28] as TEXTURE_2D | ARRAY.
    let c2_arr = arena.cbuf(2, 0x28 / 4);
    let d_arr = arena.local();
    let static_arr = arena.alloc_texture_op(
        Instruction::TEXTURE_SAMPLE,
        SamplerType::TEXTURE_2D | SamplerType::ARRAY,
        TextureFormat::Unknown,
        TextureFlags::BINDLESS,
        0,
        0,
        0,
        &[d_arr],
        &[c2_arr, u, v, layer],
    );

    // Phi read merges c[2][0x20] (2D), c[2][0x28] (2D array), and an unrelated float op.
    let c2_2d = arena.cbuf(2, 0x20 / 4);
    let unrelated = arena.local();
    let n_unrel = arena.alloc_op(Instruction::FP32 | Instruction::ADD, unrelated, &[u, v]);
    arena.push_back(b0, n_unrel);

    let phi_dst = arena.local();
    let phi = arena.alloc_phi(b2, phi_dst);
    arena.phi_add_source(phi, b0, c2_2d);
    arena.phi_add_source(phi, b1, c2_arr);
    arena.phi_add_source(phi, b2, unrelated);
    arena.push_back(b2, phi);

    let d_phi = arena.local();
    let phi_tex = arena.alloc_texture_op(
        Instruction::TEXTURE_SAMPLE,
        SamplerType::TEXTURE_2D,
        TextureFormat::Unknown,
        TextureFlags::BINDLESS,
        0,
        0,
        0,
        &[d_phi],
        &[phi_dst, u, v],
    );
    // Place phi_tex BEFORE static_arr to prove defer_several (NX-114) defers phi_tex until
    // static_arr has registered c[2][0x28] as TEXTURE_2D | ARRAY.
    arena.push_back(b2, phi_tex);
    arena.push_back(b2, static_arr);

    // Sweep 1 (defer_several = true): static_arr resolves; phi_tex stays bindless (deferred).
    assert!(bindless_elim::run_pass(&mut arena, b2, &mut rm, &mut gpu, true).is_ok());
    assert!(arena
        .op(static_arr)
        .and_then(|o| o.texture.as_deref())
        .is_some_and(|m| !m.flags.intersects(TextureFlags::BINDLESS)));
    assert!(arena
        .op(phi_tex)
        .and_then(|o| o.texture.as_deref())
        .is_some_and(|m| m.flags.intersects(TextureFlags::BINDLESS)));

    // Sweep 2 (defer_several = false): c[2][0x28] filtered out by shape, leaving only c[2][0x20]!
    assert!(bindless_elim::run_pass(&mut arena, b2, &mut rm, &mut gpu, false).is_ok());
    assert!(arena
        .op(phi_tex)
        .and_then(|o| o.texture.as_deref())
        .is_some_and(|m| !m.flags.intersects(TextureFlags::BINDLESS)));
    assert!(gpu
        .logs
        .iter()
        .any(|l| l.contains("the one constant buffer handle")));

    // Top-level BitwiseOr from c[3] with phi carrying standalone c[3][0x10] (NX-117, NX-118, NX-119, NX-121, NX-122).
    let b3 = arena.alloc_block(3);
    let c3_tex = arena.cbuf(3, 0x10 / 4);
    let c3_samp = arena.cbuf(3, 0x18 / 4);
    let or_c3 = arena.local();
    let n_or = arena.alloc_op(Instruction::BITWISE_OR, or_c3, &[c3_tex, c3_samp]);
    arena.push_back(b3, n_or);

    let phi_c3_dst = arena.local();
    let phi_c3 = arena.alloc_phi(b3, phi_c3_dst);
    arena.phi_add_source(phi_c3, b0, c3_tex); // standalone c[3] word (not a handle on its own)
    arena.phi_add_source(phi_c3, b1, or_c3); // c[3] tex | c[3] samp
    arena.phi_add_source(phi_c3, b2, unrelated);
    arena.push_back(b3, phi_c3);

    let d_c3 = arena.local();
    let tex_c3 = arena.alloc_texture_op(
        Instruction::TEXTURE_SAMPLE,
        SamplerType::TEXTURE_2D,
        TextureFormat::Unknown,
        TextureFlags::BINDLESS,
        0,
        0,
        0,
        &[d_c3],
        &[phi_c3_dst, u, v],
    );
    arena.push_back(b3, tex_c3);

    assert!(bindless_elim::run_pass(&mut arena, b3, &mut rm, &mut gpu, false).is_ok());
    assert!(arena
        .op(tex_c3)
        .and_then(|o| o.texture.as_deref())
        .is_some_and(|m| !m.flags.intersects(TextureFlags::BINDLESS)));
    let expected_c3 =
        TextureHandle::pack_offsets(0x10 / 4, 0x18 / 4, TextureHandleType::SeparateSamplerHandle);
    assert!(gpu
        .registered
        .contains(&(expected_c3, TextureHandle::pack_slots(3, 3))));
}

#[test]
fn bindless_elim_pooled_arbitrary_handle_vs_buffer_texture_and_describe_nx123_to_nx125() {
    let mut arena = IrArena::new();
    let blk = arena.alloc_block(0);
    let mut rm = ResourceManager::new(ShaderStage::Compute, None);
    let mut gpu = BindlessTestGpu::default();

    let arg = arena.argument(0);
    let c1 = arena.const_i32(1);
    let computed_handle = arena.local();
    let n_add = arena.alloc_op(Instruction::ADD, computed_handle, &[arg, c1]);
    arena.push_back(blk, n_add);

    // Pooled 2D sampled texture accepts computed arithmetic handle (NX-124, NX-125).
    let u = arena.const_f32(0.0);
    let v = arena.const_f32(0.0);
    let d_2d = arena.local();
    let tex_2d = arena.alloc_texture_op(
        Instruction::TEXTURE_SAMPLE,
        SamplerType::TEXTURE_2D,
        TextureFormat::Unknown,
        TextureFlags::BINDLESS,
        0,
        0,
        0,
        &[d_2d],
        &[computed_handle, u, v],
    );
    arena.push_back(blk, tex_2d);

    // Sampled TextureBuffer with computed handle is NOT pooled -> deleted and dest copied to 0.
    let coord = arena.const_i32(0);
    let d_buf = arena.local();
    let tex_buf = arena.alloc_texture_op(
        Instruction::TEXTURE_SAMPLE,
        SamplerType::TEXTURE_BUFFER,
        TextureFormat::Unknown,
        TextureFlags::BINDLESS | TextureFlags::INT_COORDS,
        0,
        0,
        0,
        &[d_buf],
        &[computed_handle, coord],
    );
    arena.push_back(blk, tex_buf);

    // Verify NX-123 describe helper formats operand trees cleanly.
    let desc = bindless_elim::describe(&arena, computed_handle, 0);
    assert!(desc.contains("0x1"));

    assert!(bindless_elim::run_pass(&mut arena, blk, &mut rm, &mut gpu, false).is_ok());

    // tex_2d turned into pooled array with separate sampler source inserted at index 1.
    assert!(arena
        .op(tex_2d)
        .and_then(|o| o.texture.as_deref())
        .is_some_and(|m| !m.flags.intersects(TextureFlags::BINDLESS) && m.sampler_binding >= 0));
    assert_eq!(arena.op(tex_2d).map(|o| o.sources.len()), Some(4));

    // tex_buf deleted and replaced with Copy(d_buf, 0).
    let nodes = arena.block_nodes(blk);
    assert!(!nodes.contains(&tex_buf));
    assert!(gpu
        .logs
        .iter()
        .any(|l| l.contains("Failed to find handle source")));
}

#[test]
fn bindless_elim_1d_rewrite_and_multi_candidate_select() {
    let mut arena = IrArena::new();
    let b0 = arena.alloc_block(0);
    let b1 = arena.alloc_block(1);
    let mut rm = ResourceManager::new(ShaderStage::Fragment, None);
    let mut gpu = BindlessTestGpu {
        sampler_type_override: Some(SamplerType::TEXTURE_1D),
        ..Default::default()
    };

    // TextureBuffer with static c[2] handle whose descriptor is 1D -> rewrites to 2D + inserts y=0 & lod=0.
    let c2_h = arena.cbuf(2, 0x20 / 4);
    let x = arena.const_i32(3);
    let d0 = arena.local();
    let tex1d = arena.alloc_texture_op(
        Instruction::TEXTURE_SAMPLE,
        SamplerType::TEXTURE_BUFFER,
        TextureFormat::Unknown,
        TextureFlags::BINDLESS | TextureFlags::INT_COORDS,
        0,
        0,
        0,
        &[d0],
        &[c2_h, x],
    );
    arena.push_back(b0, tex1d);

    assert!(bindless_elim::run_pass(&mut arena, b0, &mut rm, &mut gpu, false).is_ok());
    let meta = arena.op(tex1d).and_then(|o| o.texture.as_deref());
    assert_eq!(meta.map(|m| m.ty), Some(SamplerType::TEXTURE_2D));
    assert!(meta.is_some_and(|m| m.flags.contains(TextureFlags::LOD_LEVEL)));
    // Sources after stripping handle: [x, y=0, lod=0].
    assert_eq!(arena.op(tex1d).map(|o| o.sources.len()), Some(3));

    // Multi-candidate runtime selection: two compatible c[2] words + undef.
    let c2_a = arena.cbuf(2, 0x30 / 4);
    let c2_b = arena.cbuf(2, 0x38 / 4);
    let undef = arena.undef();
    let phi_dst = arena.local();
    let phi = arena.alloc_phi(b1, phi_dst);
    arena.phi_add_source(phi, b0, c2_a);
    arena.phi_add_source(phi, b1, c2_b);
    let b2 = arena.alloc_block(2);
    arena.phi_add_source(phi, b2, undef);
    arena.push_back(b1, phi);

    let u = arena.const_f32(0.0);
    let v = arena.const_f32(0.0);
    let d_sel = arena.local();
    let tex_sel = arena.alloc_texture_op(
        Instruction::TEXTURE_SAMPLE,
        SamplerType::TEXTURE_2D,
        TextureFormat::Unknown,
        TextureFlags::BINDLESS,
        0,
        0,
        0,
        &[d_sel],
        &[phi_dst, u, v],
    );
    arena.push_back(b1, tex_sel);

    assert!(bindless_elim::run_pass(&mut arena, b1, &mut rm, &mut gpu, false).is_ok());
    let insts: Vec<Instruction> = arena
        .block_nodes(b1)
        .into_iter()
        .filter_map(|nid| arena.op(nid).map(|o| o.inst))
        .collect();
    assert!(insts.contains(&Instruction::COMPARE_EQUAL));
    assert!(insts.contains(&Instruction::CONDITIONAL_SELECT));
    assert_eq!(
        insts
            .iter()
            .filter(|&&i| i == Instruction::TEXTURE_SAMPLE)
            .count(),
        2
    );
}

#[test]
fn bindless_to_array_cap32_fire_emblem_base_and_ampere_c0_nx129_to_nx132() {
    let mut arena = IrArena::new();
    let blk = arena.alloc_block(0);
    let mut rm = ResourceManager::new(ShaderStage::Compute, None);
    let mut gpu = BindlessTestGpu {
        buf_tex_len: 128,
        c0_layout: Some(vec![2, 1, 4, 0, 16]),
        ..Default::default()
    };

    let c0 = arena.const_i32(0);
    let c2 = arena.const_i32(2);
    let c3 = arena.const_i32(3);
    let raw_idx = arena.argument(0);

    // Case 1 (NX-129, NX-130): Image load from c[14] (non-c[2]) is capped at 32 elements.
    let cb14_binding = rm.get_constant_buffer_binding(&mut gpu, 14);
    let b14 = arena.const_i32(cb14_binding);
    let v_idx = arena.local();
    let n = arena.alloc_op(Instruction::ADD, v_idx, &[raw_idx, c0]);
    arena.push_back(blk, n);
    let e_idx = arena.local();
    let n = arena.alloc_op(Instruction::BITWISE_AND, e_idx, &[raw_idx, c3]);
    arena.push_back(blk, n);
    let h_img = arena.local();
    let ldc_img = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::ConstantBuffer,
        h_img,
        &[b14, c0, v_idx, e_idx],
    );
    arena.push_back(blk, ldc_img);

    let d_img = arena.local();
    let img_op = arena.alloc_texture_op(
        Instruction::IMAGE_LOAD,
        SamplerType::TEXTURE_2D,
        TextureFormat::R32Uint,
        TextureFlags::BINDLESS,
        0,
        0,
        0,
        &[d_img],
        &[h_img, c0, c0],
    );
    arena.push_back(blk, img_op);

    // Case 2 (NX-131, NX-132): Fire Emblem Fortune's Weave cube map in c[14] at base 0x440
    // (0x440 / 8 = 136 >= buf_tex_len 128), vec_index = ((raw_idx + 0x440) >> 2) >> 2.
    let c_base = arena.const_i32(0x440);
    let addr = arena.local();
    let n = arena.alloc_op(Instruction::ADD, addr, &[raw_idx, c_base]);
    arena.push_back(blk, n);
    let word = arena.local();
    let n = arena.alloc_op(Instruction::SHIFT_RIGHT_U32, word, &[addr, c2]);
    arena.push_back(blk, n);
    let fe_vec = arena.local();
    let n = arena.alloc_op(Instruction::SHIFT_RIGHT_U32, fe_vec, &[word, c2]);
    arena.push_back(blk, n);
    let h_fe = arena.local();
    let ldc_fe = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::ConstantBuffer,
        h_fe,
        &[b14, c0, fe_vec, e_idx],
    );
    arena.push_back(blk, ldc_fe);

    let f0 = arena.const_f32(0.0);
    let d_fe = arena.local();
    let fe_op = arena.alloc_texture_op(
        Instruction::TEXTURE_SAMPLE,
        SamplerType::TEXTURE_CUBE,
        TextureFormat::Unknown,
        TextureFlags::BINDLESS,
        0,
        0,
        0,
        &[d_fe],
        &[h_fe, f0, f0, f0],
    );
    arena.push_back(blk, fe_op);

    // Case 3: Ampere compute c[0] indexed texture handle -> remapped to c[2] with ConditionalSelect.
    let cb0_binding = rm.get_constant_buffer_binding(&mut gpu, 0);
    let b0 = arena.const_i32(cb0_binding);
    let h_c0 = arena.local();
    let ldc_c0 = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::ConstantBuffer,
        h_c0,
        &[b0, c0, v_idx, e_idx],
    );
    arena.push_back(blk, ldc_c0);

    let d_c0 = arena.local();
    let c0_op = arena.alloc_texture_op(
        Instruction::TEXTURE_SAMPLE,
        SamplerType::TEXTURE_2D,
        TextureFormat::Unknown,
        TextureFlags::BINDLESS,
        0,
        0,
        0,
        &[d_c0],
        &[h_c0, f0, f0],
    );
    arena.push_back(blk, c0_op);

    bindless_array::run_pass(&mut arena, blk, &mut rm, &mut gpu);

    // Verify all 3 cleared BINDLESS flag.
    for node in [img_op, fe_op, c0_op] {
        assert!(arena
            .op(node)
            .and_then(|o| o.texture.as_deref())
            .is_some_and(|m| !m.flags.intersects(TextureFlags::BINDLESS)));
    }

    // Verify Case 1 clamped to 32 - 1 = 31 (NX-130).
    let img_idx_src = arena
        .op(img_op)
        .and_then(|o| o.get_source(0))
        .unwrap_or(OperandId::NONE);
    let img_clamp_val = arena
        .operand(img_idx_src)
        .and_then(|o| arena.op(o.asg_op))
        .and_then(|op| op.get_source(1))
        .and_then(|s| arena.operand(s))
        .map(|o| o.value);
    assert_eq!(img_clamp_val, Some(31));

    // Verify Case 2 registered array at handle_index = 0x440 / 4 = 0x110 (NX-131, NX-132).
    assert!(gpu.registered.contains(&(0x440 / 4, 14)));

    // Verify Case 3 remapped slot 0 -> slot 2 and inserted CompareLessU32 + ConditionalSelect.
    assert!(gpu.registered.contains(&(0, 2)));
    let insts: Vec<Instruction> = arena
        .block_nodes(blk)
        .into_iter()
        .filter_map(|nid| arena.op(nid).map(|o| o.inst))
        .collect();
    assert!(insts.contains(&Instruction::COMPARE_LESS_U32));
    assert!(insts.contains(&Instruction::CONDITIONAL_SELECT));
}
