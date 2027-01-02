// SPDX-License-Identifier: MIT
//! Unit tests for WU-7.6.3 (`GlobalToStorage`) covering all 17 `nxnative:` invariants
//! (`NX-135`..`NX-151`).

use polar_xlate_emit::{ResourceManager, GMEM_MAP_CB_SLOT};
use polar_xlate_ir::{
    FuncId, GpuAccessor, Instruction, IrArena, OperandId, SetBindingPair, ShaderLogger,
    ShaderStage, StorageKind, TargetLanguage,
};

use crate::helpers::HelperFunctionManager;
use crate::opt::global_to_storage;

struct GtsTestGpu {
    unaligned_sb: bool,
    sb_alignment: i32,
    host_storage_handles: bool,
    logs: Vec<String>,
    next_sb_binding: i32,
}

impl Default for GtsTestGpu {
    fn default() -> Self {
        Self {
            unaligned_sb: false,
            sb_alignment: 16,
            host_storage_handles: true,
            logs: Vec::new(),
            next_sb_binding: 0,
        }
    }
}

impl ShaderLogger for GtsTestGpu {
    fn log(&mut self, message: &str) {
        self.logs.push(message.to_owned());
    }
}

impl GpuAccessor for GtsTestGpu {
    fn get_code_bytes(&self, _address: u64) -> &[u8] {
        &[]
    }

    fn create_constant_buffer_binding(&mut self, index: i32) -> SetBindingPair {
        SetBindingPair::new(0, index)
    }

    fn create_storage_buffer_binding(&mut self, _index: i32) -> SetBindingPair {
        let b = self.next_sb_binding;
        self.next_sb_binding += 1;
        SetBindingPair::new(1, b)
    }

    fn create_texture_binding(&mut self, index: i32, _is_buffer: bool) -> SetBindingPair {
        SetBindingPair::new(2, index)
    }

    fn create_image_binding(&mut self, index: i32, _is_buffer: bool) -> SetBindingPair {
        SetBindingPair::new(3, index)
    }

    fn query_sampler_array_length_from_pool(&self) -> i32 {
        0
    }

    fn query_texture_array_length_from_buffer(&self, _slot: i32) -> i32 {
        0
    }

    fn query_texture_array_length_from_pool(&self) -> i32 {
        0
    }

    fn query_has_unaligned_storage_buffer(&self) -> bool {
        self.unaligned_sb
    }

    fn query_host_storage_buffer_offset_alignment(&self) -> i32 {
        self.sb_alignment
    }

    fn query_host_storage_handles(&self) -> bool {
        self.host_storage_handles
    }
}

#[test]
fn gts_inline_aligned_and_unaligned_ssbo() {
    // Unaligned SSBO: offset = global_addr - (c[0][0] & -64), then >> 2 -> Load(StorageBuffer).
    let mut arena = IrArena::new();
    let blk = arena.alloc_block(0);
    let mut hfm = HelperFunctionManager::new(vec![FuncId::NONE], ShaderStage::Compute);
    let mut rm = ResourceManager::new(ShaderStage::Compute, None);
    let mut gpu = GtsTestGpu {
        unaligned_sb: true,
        sb_alignment: 64,
        ..Default::default()
    };

    let base_lo = arena.cbuf(0, 0);
    let base_hi = arena.cbuf(0, 1);
    let byte_off = arena.argument(0);
    let addr_lo = arena.local();
    let n_add = arena.alloc_op(Instruction::ADD, addr_lo, &[base_lo, byte_off]);
    arena.push_back(blk, n_add);

    let dst = arena.local();
    let ldg = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::GlobalMemory,
        dst,
        &[addr_lo, base_hi],
    );
    arena.push_back(blk, ldg);

    assert!(global_to_storage::run_pass(
        &mut arena,
        &mut hfm,
        &[blk],
        &mut rm,
        &mut gpu,
        TargetLanguage::Spirv,
        false,
    )
    .is_ok());

    let insts: Vec<(Instruction, StorageKind)> = arena
        .block_nodes(blk)
        .into_iter()
        .filter_map(|nid| arena.op(nid).map(|o| (o.inst, o.storage_kind)))
        .collect();
    assert_eq!(
        insts,
        vec![
            (Instruction::ADD, StorageKind::None),
            (Instruction::BITWISE_AND, StorageKind::None),
            (Instruction::SUBTRACT, StorageKind::None),
            (Instruction::SHIFT_RIGHT_U32, StorageKind::None),
            (Instruction::LOAD, StorageKind::StorageBuffer),
        ]
    );
    // Check alignment mask is -64.
    let mask_node = arena.block_nodes(blk)[1];
    assert_eq!(
        arena
            .op(mask_node)
            .and_then(|o| o.get_source(1))
            .and_then(|s| arena.operand(s))
            .map(|o| o.value),
        Some(-64)
    );
    assert_eq!(rm.get_storage_buffer_descriptors().len(), 1);
    let desc = &rm.get_storage_buffer_descriptors()[0];
    assert_eq!((desc.slot, desc.sb_cb_slot, desc.sb_cb_offset), (0, 0, 0));
}

#[test]
fn gts_push_cb24_and_ampere_handle_unwrap_nx135_to_nx137_nx139_nx150_nx151() {
    let mut arena = IrArena::new();
    let blk = arena.alloc_block(0);
    let mut hfm = HelperFunctionManager::new(vec![FuncId::NONE], ShaderStage::Compute);
    let mut rm = ResourceManager::new(ShaderStage::Compute, None);
    let mut gpu = GtsTestGpu {
        host_storage_handles: true,
        ..Default::default()
    };

    // Case 1 (NX-135, NX-137): c[24][4] + c[1][0] prefers push bank c[24] over c[1].
    let push_base = arena.cbuf(24, 4);
    let c1_off = arena.cbuf(1, 0);
    let push_hi = arena.cbuf(24, 5);
    let addr1 = arena.local();
    let n = arena.alloc_op(Instruction::ADD, addr1, &[push_base, c1_off]);
    arena.push_back(blk, n);
    let d1 = arena.local();
    let ldg1 = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::GlobalMemory,
        d1,
        &[addr1, push_hi],
    );
    arena.push_back(blk, ldg1);

    // Case 2 (NX-136, NX-139, NX-151): Ampere bindless CB handle (c[0][4] << 4) + arg0.
    let cb_handle = arena.cbuf(0, 4);
    let c4 = arena.const_i32(4);
    let shifted_handle = arena.local();
    let n = arena.alloc_op(Instruction::SHIFT_LEFT, shifted_handle, &[cb_handle, c4]);
    arena.push_back(blk, n);
    let arg0 = arena.argument(0);
    let addr2 = arena.local();
    let n = arena.alloc_op(Instruction::ADD, addr2, &[shifted_handle, arg0]);
    arena.push_back(blk, n);
    let d2 = arena.local();
    let ldg2 = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::GlobalMemory,
        d2,
        &[addr2, arg0],
    );
    arena.push_back(blk, ldg2);

    // Case 3 (NX-150, EA SPORTS FC 27): c[0][8] + (c[3][0] << 4) uses c[0][8] as base and
    // keeps the SHIFTED operand `c[3][0] << 4` as the offset!
    let c0_base = arena.cbuf(0, 8);
    let c3_word = arena.cbuf(3, 0);
    let c3_shifted = arena.local();
    let n = arena.alloc_op(Instruction::SHIFT_LEFT, c3_shifted, &[c3_word, c4]);
    arena.push_back(blk, n);
    let addr3 = arena.local();
    let n = arena.alloc_op(Instruction::ADD, addr3, &[c0_base, c3_shifted]);
    arena.push_back(blk, n);
    let d3 = arena.local();
    let ldg3 = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::GlobalMemory,
        d3,
        &[addr3, arg0],
    );
    arena.push_back(blk, ldg3);

    assert!(global_to_storage::run_pass(
        &mut arena,
        &mut hfm,
        &[blk],
        &mut rm,
        &mut gpu,
        TargetLanguage::Spirv,
        true,
    )
    .is_ok());

    let descs = rm.get_storage_buffer_descriptors();
    assert!(descs
        .iter()
        .any(|d| d.sb_cb_slot == 24 && d.sb_cb_offset == 4));
    assert!(descs
        .iter()
        .any(|d| d.sb_cb_slot == 0 && d.sb_cb_offset == 4));
    assert!(descs
        .iter()
        .any(|d| d.sb_cb_slot == 0 && d.sb_cb_offset == 8));

    // Verify Case 3's ShiftRightU32 shifted `c3_shifted` (NOT raw `c3_word`).
    let shr_uses_shifted = arena.block_nodes(blk).into_iter().any(|nid| {
        arena.op(nid).is_some_and(|op| {
            op.inst == Instruction::SHIFT_RIGHT_U32 && op.get_source(0) == Some(c3_shifted)
        })
    });
    assert!(
        shr_uses_shifted,
        "NX-150: offset must keep the shifted value (c[3][0] << 4)"
    );
}

#[test]
fn gts_multi_target_handle_decode_and_partly_traced_raw_fallback_nx141_to_nx149() {
    let mut arena = IrArena::new();
    let b0 = arena.alloc_block(0);
    let b1 = arena.alloc_block(1);
    let b2 = arena.alloc_block(2);
    let b_merge = arena.alloc_block(3);
    let mut hfm = HelperFunctionManager::new(vec![FuncId::NONE], ShaderStage::Compute);
    let mut rm = ResourceManager::new(ShaderStage::Compute, None);
    let mut gpu = GtsTestGpu {
        host_storage_handles: true,
        ..Default::default()
    };

    // Path 0: normal c[0][0] storage buffer.
    let c0_0 = arena.cbuf(0, 0);
    // Path 1: Ampere bindless CB handle c[24][4] << 4 (NX-143, NX-149).
    let c24_4 = arena.cbuf(24, 4);
    let c4 = arena.const_i32(4);
    let h_shifted = arena.local();
    let n = arena.alloc_op(Instruction::SHIFT_LEFT, h_shifted, &[c24_4, c4]);
    arena.push_back(b1, n);
    // Path 2: untraced address loaded from memory (PRAGMATA NX-141, NX-142, NX-148).
    let arg0 = arena.argument(0);
    let untraced_addr = arena.local();
    let n = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::StorageBuffer,
        untraced_addr,
        &[arg0],
    );
    arena.push_back(b2, n);

    let phi_lo = arena.local();
    let phi = arena.alloc_phi(b_merge, phi_lo);
    arena.phi_add_source(phi, b0, c0_0);
    arena.phi_add_source(phi, b1, h_shifted);
    arena.phi_add_source(phi, b2, untraced_addr);
    arena.push_back(b_merge, phi);

    let hi = arena.argument(1);
    let dst = arena.local();
    let ldg = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::GlobalMemory,
        dst,
        &[phi_lo, hi],
    );
    arena.push_back(b_merge, ldg);

    assert!(global_to_storage::run_pass(
        &mut arena,
        &mut hfm,
        &[b0, b1, b2, b_merge],
        &mut rm,
        &mut gpu,
        TargetLanguage::Spirv,
        true,
    )
    .is_ok());

    assert!(rm.properties.uses_physical_pointers);
    assert!(gpu
        .logs
        .iter()
        .any(|l| l.contains("traced to a storage buffer on some paths only")));

    let funcs = hfm.into_functions();
    let names: Vec<String> = funcs
        .iter()
        .filter_map(|&fid| arena.function(fid).map(|f| f.name.clone()))
        .collect();
    assert!(names.iter().any(|n| n == "LoadMultiRaw"), "got {names:?}");
    assert!(
        names.iter().any(|n| n == "LoadMulti_c0o0_c24o4h_raw"),
        "expected multi-target with handle tag 'h' and '_raw', got {names:?}"
    );
}

#[test]
fn gts_raw_store_write_log_and_raw_vector_load_nx138_nx140_nx144_to_nx147() {
    let mut arena = IrArena::new();
    let blk = arena.alloc_block(0);
    let mut hfm = HelperFunctionManager::new(vec![FuncId::NONE], ShaderStage::Compute);
    let mut rm = ResourceManager::new(ShaderStage::Compute, None);
    let mut gpu = GtsTestGpu::default();

    let ptr_lo = arena.argument(0);
    let ptr_hi = arena.argument(1);
    let store_val = arena.argument(2);

    // 1. Untraced 128-bit vector global load (4 words, group 7).
    let mut load_nodes = Vec::new();
    for word in 0..4 {
        let d = arena.local();
        let nid = arena.alloc_storage_op(
            Instruction::LOAD,
            StorageKind::GlobalMemory,
            d,
            &[ptr_lo, ptr_hi],
        );
        if let Some(op) = arena.op_mut(nid) {
            op.global_vector_count = 4;
            op.global_vector_word = word;
            op.global_vector_group = 7;
        }
        arena.push_back(blk, nid);
        load_nodes.push(nid);
    }

    // 2. Untraced global store -> reserves GMEM_MAP_CB_SLOT offset 0 + write log offset 1 (NX-145).
    let stg = arena.alloc_storage_op(
        Instruction::STORE,
        StorageKind::GlobalMemory,
        OperandId::NONE,
        &[ptr_lo, ptr_hi, store_val],
    );
    arena.push_back(blk, stg);

    assert!(global_to_storage::run_pass(
        &mut arena,
        &mut hfm,
        &[blk],
        &mut rm,
        &mut gpu,
        TargetLanguage::Spirv,
        true,
    )
    .is_ok());

    assert!(rm.properties.uses_physical_pointers);
    let descs = rm.get_storage_buffer_descriptors();
    assert!(descs
        .iter()
        .any(|d| d.sb_cb_slot == GMEM_MAP_CB_SLOT as u8 && d.sb_cb_offset == 0));
    assert!(descs
        .iter()
        .any(|d| d.sb_cb_slot == GMEM_MAP_CB_SLOT as u8 && d.sb_cb_offset == 1));

    // Block should contain: Call(LoadMultiRawV4), Copy.GlobalMemory(w0), 3x Load(LocalMemory, gmem_vec, 0..3),
    // 3x plain Copy(StorageKind::None), Call(StoreMultiRaw).
    let local_vec_loads = arena
        .block_nodes(blk)
        .into_iter()
        .filter(|&nid| {
            arena.op(nid).is_some_and(|o| {
                o.inst == Instruction::LOAD && o.storage_kind == StorageKind::LocalMemory
            })
        })
        .count();
    assert_eq!(local_vec_loads, 3);

    let funcs = hfm.into_functions();
    let names: Vec<String> = funcs
        .iter()
        .filter_map(|&fid| arena.function(fid).map(|f| f.name.clone()))
        .collect();
    assert!(names.iter().any(|n| n == "LoadMultiRawV4"), "got {names:?}");
    assert!(names.iter().any(|n| n == "StoreMultiRaw"), "got {names:?}");
    let _ = load_nodes;
}

#[test]
fn gts_small_int_helpers_and_local_memory_address_tracking() {
    let mut arena = IrArena::new();
    let blk = arena.alloc_block(0);
    let mut hfm = HelperFunctionManager::new(vec![FuncId::NONE], ShaderStage::Compute);
    let mut rm = ResourceManager::new(ShaderStage::Compute, None);
    let mut gpu = GtsTestGpu::default();

    // Store c[0][2] + arg0 into LocalMemory slot 4, load it back, and do GlobalMemoryU8 load + GlobalMemoryS16 store.
    let base = arena.cbuf(0, 2);
    let base_hi = arena.cbuf(0, 3);
    let off = arena.argument(0);
    let addr = arena.local();
    let n = arena.alloc_op(Instruction::ADD, addr, &[base, off]);
    arena.push_back(blk, n);

    let lmem_id = arena.const_i32(0);
    let slot4 = arena.const_i32(4);
    let st_lmem = arena.alloc_storage_op(
        Instruction::STORE,
        StorageKind::LocalMemory,
        OperandId::NONE,
        &[lmem_id, slot4, addr],
    );
    arena.push_back(blk, st_lmem);

    let reloaded_addr = arena.local();
    let ld_lmem = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::LocalMemory,
        reloaded_addr,
        &[lmem_id, slot4],
    );
    arena.push_back(blk, ld_lmem);

    let u8_val = arena.local();
    let ld_u8 = arena.alloc_storage_op(
        Instruction::LOAD,
        StorageKind::GlobalMemoryU8,
        u8_val,
        &[reloaded_addr, base_hi],
    );
    arena.push_back(blk, ld_u8);

    let st_s16 = arena.alloc_storage_op(
        Instruction::STORE,
        StorageKind::GlobalMemoryS16,
        OperandId::NONE,
        &[reloaded_addr, base_hi, u8_val],
    );
    arena.push_back(blk, st_s16);

    assert!(global_to_storage::run_pass(
        &mut arena,
        &mut hfm,
        &[blk],
        &mut rm,
        &mut gpu,
        TargetLanguage::Spirv,
        false,
    )
    .is_ok());

    let funcs = hfm.into_functions();
    let names: Vec<String> = funcs
        .iter()
        .filter_map(|&fid| arena.function(fid).map(|f| f.name.clone()))
        .collect();
    assert!(names.iter().any(|n| n == "LoadU8_c0o2"), "got {names:?}");
    assert!(names.iter().any(|n| n == "StoreS16_c0o2"), "got {names:?}");
}
