// SPDX-License-Identifier: MIT
//! SSA register renaming and on-demand phi node materialization.
//!
//! Ported 1:1 from `Ryujinx.Graphics.Shader/Translation/Ssa.cs` with strictly
//! deterministic `BTreeMap` / dense-vector maps (no hash-table iteration).

use std::collections::{BTreeMap, VecDeque};

use polar_xlate_ir::{
    register_consts, BlockId, IrArena, NodeId, OperandId, Register, RegisterType,
};

const GPRS_AND_PREDS_COUNT: usize =
    (register_consts::GPRS_COUNT + register_consts::PREDS_COUNT) as usize;
const UNIFORMS_BASE: usize = GPRS_AND_PREDS_COUNT + (register_consts::FLAGS_COUNT as usize);
const UNIFORM_PREDS_BASE: usize = UNIFORMS_BASE + (register_consts::UNIFORMS_COUNT as usize);
const SHADOWS_BASE: usize = UNIFORM_PREDS_BASE + (register_consts::UNIFORM_PREDS_COUNT as usize);

struct DefMap {
    map: BTreeMap<Register, OperandId>,
    phi_masks: Vec<u64>,
}

impl DefMap {
    fn new(keys: usize) -> Self {
        Self {
            map: BTreeMap::new(),
            phi_masks: vec![0; keys.div_ceil(64)],
        }
    }

    #[inline]
    fn try_add_operand(&mut self, reg: Register, operand: OperandId) -> bool {
        if self.map.contains_key(&reg) {
            return false;
        }
        self.map.insert(reg, operand);
        true
    }

    #[inline]
    fn get_operand(&self, reg: Register) -> Option<OperandId> {
        self.map.get(&reg).copied()
    }

    #[inline]
    fn add_phi(&mut self, reg: Register) -> bool {
        let key = get_key_from_register(reg);
        let index = key / 64;
        let bit = key & 63;
        let mask = 1u64 << bit;
        if let Some(word) = self.phi_masks.get_mut(index) {
            if (*word & mask) != 0 {
                return false;
            }
            *word |= mask;
            true
        } else {
            false
        }
    }

    #[inline]
    fn has_phi(&self, reg: Register) -> bool {
        let key = get_key_from_register(reg);
        let index = key / 64;
        let bit = key & 63;
        self.phi_masks
            .get(index)
            .is_some_and(|&word| (word & (1u64 << bit)) != 0)
    }
}

struct LocalDefMap {
    map: Vec<OperandId>,
    uses: Vec<usize>,
    use_count: usize,
}

impl LocalDefMap {
    fn new(keys: usize) -> Self {
        Self {
            map: vec![OperandId::NONE; keys],
            uses: vec![0; keys],
            use_count: 0,
        }
    }

    #[inline]
    fn get(&self, key: usize) -> OperandId {
        self.map.get(key).copied().unwrap_or(OperandId::NONE)
    }

    #[inline]
    fn add(&mut self, key: usize, operand: OperandId) {
        if key < self.map.len() {
            if self.map[key].is_none() {
                self.uses[self.use_count] = key;
                self.use_count += 1;
            }
            self.map[key] = operand;
        }
    }

    #[inline]
    fn get_use(&self, index: usize) -> (usize, OperandId) {
        let key = self.uses[index];
        (key, self.map[key])
    }

    fn clear(&mut self) {
        for i in 0..self.use_count {
            self.map[self.uses[i]] = OperandId::NONE;
        }
        self.use_count = 0;
    }
}

#[derive(Debug, Clone, Copy)]
struct Definition {
    block: BlockId,
    local: OperandId,
}

/// Convert register operands in `blocks` into SSA `LocalVariable` operands and
/// materialize required [`polar_xlate_ir::PhiNodeData`] nodes (`Ssa.Rename`).
pub fn rename(arena: &mut IrArena, blocks: &[BlockId]) {
    if blocks.is_empty() {
        return;
    }

    // Size register maps to the highest shadow register actually present in `blocks`.
    let mut shadow_count: usize = 0;
    for &block_id in blocks {
        let mut node = arena.block_head(block_id);
        while node.is_some() {
            let next = arena.next_node(node);
            if let Some(op) = arena.op(node) {
                for &op_id in op.dests.iter().chain(op.sources.iter()) {
                    if let Some(reg) = arena.operand(op_id).and_then(|o| o.register()) {
                        if reg.ty == RegisterType::Shadow && reg.index >= 0 {
                            let needed = (reg.index as usize) + 1;
                            if needed > shadow_count {
                                shadow_count = needed;
                            }
                        }
                    }
                }
            }
            node = next;
        }
    }

    let keys = SHADOWS_BASE + shadow_count;
    let mut global_defs: Vec<DefMap> = (0..blocks.len()).map(|_| DefMap::new(keys)).collect();
    let mut local_defs = LocalDefMap::new(keys);
    let mut df_phi_blocks: VecDeque<BlockId> = VecDeque::new();

    // First pass: rename intra-block definitions/uses and mark iterated dominance frontiers for phis.
    for &block_id in blocks {
        let blk_index = match arena.block(block_id) {
            Some(b) => b.index as usize,
            None => continue,
        };

        let mut node = arena.block_head(block_id);
        while node.is_some() {
            let next = arena.next_node(node);
            if let Some((sources, dests)) = arena
                .op(node)
                .map(|op| (op.sources.clone(), op.dests.clone()))
            {
                for (index, src_id) in sources.into_iter().enumerate() {
                    if let Some(reg) = register_of(arena, src_id) {
                        let local = local_defs.get(get_key_from_register(reg));
                        if local.is_some() {
                            arena.set_source(node, index, local);
                        }
                    }
                }

                for (index, dst_id) in dests.into_iter().enumerate() {
                    if let Some(reg) = register_of(arena, dst_id) {
                        let local = arena.local();
                        local_defs.add(get_key_from_register(reg), local);
                        arena.set_dest(node, index, local);
                    }
                }
            }
            node = next;
        }

        for i in 0..local_defs.use_count {
            let (key, local) = local_defs.get_use(i);
            let reg = get_register_from_key(key);

            global_defs[blk_index].try_add_operand(reg, local);
            df_phi_blocks.push_back(block_id);

            while let Some(df_phi_block) = df_phi_blocks.pop_front() {
                let frontiers: Vec<BlockId> = arena
                    .block(df_phi_block)
                    .map(|b| b.dominance_frontiers.iter().copied().collect())
                    .unwrap_or_default();
                for dom_frontier in frontiers {
                    if let Some(df_idx) = arena.block(dom_frontier).map(|b| b.index as usize) {
                        if df_idx < global_defs.len() && global_defs[df_idx].add_phi(reg) {
                            df_phi_blocks.push_back(dom_frontier);
                        }
                    }
                }
            }
        }

        local_defs.clear();
    }

    // Second pass: resolve cross-block register uses via dominator walk and lazy phi insertion.
    for (i, &block_id) in blocks.iter().enumerate() {
        let mut node = arena.block_head(block_id);
        while node.is_some() {
            let next = arena.next_node(node);
            if let Some(sources) = arena.op(node).map(|op| op.sources.clone()) {
                for (index, src_id) in sources.into_iter().enumerate() {
                    if let Some(reg) = register_of(arena, src_id) {
                        let key = get_key_from_register(reg);
                        let local = local_defs.get(key);
                        let resolved = if local.is_some() {
                            local
                        } else {
                            let found =
                                find_definition_for_curr(arena, &mut global_defs, block_id, reg);
                            local_defs.add(key, found);
                            found
                        };
                        arena.set_source(node, index, resolved);
                    }
                }
            }
            node = next;
        }

        if i + 1 < blocks.len() {
            local_defs.clear();
        }
    }
}

#[inline]
fn register_of(arena: &IrArena, operand_id: OperandId) -> Option<Register> {
    arena.operand(operand_id)?.register()
}

fn find_definition_for_curr(
    arena: &mut IrArena,
    global_defs: &mut [DefMap],
    current: BlockId,
    reg: Register,
) -> OperandId {
    let Some((cur_idx, idom)) = arena
        .block(current)
        .map(|b| (b.index as usize, b.immediate_dominator))
    else {
        return arena.undef();
    };

    if global_defs[cur_idx].has_phi(reg) {
        return insert_phi(arena, global_defs, current, reg);
    }

    if idom.is_some() && current != idom {
        return find_definition(arena, global_defs, idom, reg).local;
    }

    arena.undef()
}

fn find_definition(
    arena: &mut IrArena,
    global_defs: &mut [DefMap],
    current: BlockId,
    reg: Register,
) -> Definition {
    let mut blk = current;
    while blk.is_some() {
        let Some((blk_idx, idom)) = arena
            .block(blk)
            .map(|b| (b.index as usize, b.immediate_dominator))
        else {
            break;
        };

        if let Some(last_def) = global_defs[blk_idx].get_operand(reg) {
            return Definition {
                block: blk,
                local: last_def,
            };
        }

        if global_defs[blk_idx].has_phi(reg) {
            let local = insert_phi(arena, global_defs, blk, reg);
            return Definition { block: blk, local };
        }

        if idom.is_none() || idom == blk {
            break;
        }
        blk = idom;
    }

    let undef = arena.undef();
    Definition {
        block: current,
        local: undef,
    }
}

fn insert_phi(
    arena: &mut IrArena,
    global_defs: &mut [DefMap],
    block_id: BlockId,
    reg: Register,
) -> OperandId {
    let local = arena.local();
    let phi_node = arena.alloc_phi(block_id, local);
    add_phi(arena, block_id, phi_node);

    let (blk_idx, preds) = match arena.block(block_id) {
        Some(b) => (b.index as usize, b.predecessors.clone()),
        None => return local,
    };

    global_defs[blk_idx].try_add_operand(reg, local);

    for pred in preds {
        let def = find_definition(arena, global_defs, pred, reg);
        arena.phi_add_source(phi_node, def.block, def.local);
    }

    local
}

/// Insert `phi_node` immediately after any existing phi nodes at the head of `block_id`.
fn add_phi(arena: &mut IrArena, block_id: BlockId, phi_node: NodeId) {
    let mut cursor = arena.block_head(block_id);
    if cursor.is_some() {
        loop {
            let next = arena.next_node(cursor);
            if next.is_some() && arena.phi(next).is_some() {
                cursor = next;
            } else {
                break;
            }
        }
    }

    if cursor.is_some() && arena.phi(cursor).is_some() {
        arena.insert_after(cursor, phi_node);
    } else {
        arena.push_front(block_id, phi_node);
    }
}

#[inline]
const fn get_key_from_register(reg: Register) -> usize {
    let idx = reg.index as usize;
    match reg.ty {
        RegisterType::Gpr => idx,
        RegisterType::Predicate => (register_consts::GPRS_COUNT as usize) + idx,
        RegisterType::Flag => GPRS_AND_PREDS_COUNT + idx,
        RegisterType::Uniform => UNIFORMS_BASE + idx,
        RegisterType::UniformPredicate => UNIFORM_PREDS_BASE + idx,
        RegisterType::Shadow => SHADOWS_BASE + idx,
    }
}

#[inline]
const fn get_register_from_key(key: usize) -> Register {
    let gprs = register_consts::GPRS_COUNT as usize;
    if key < gprs {
        Register::new(key as i32, RegisterType::Gpr)
    } else if key < GPRS_AND_PREDS_COUNT {
        Register::new((key - gprs) as i32, RegisterType::Predicate)
    } else if key < UNIFORMS_BASE {
        Register::new((key - GPRS_AND_PREDS_COUNT) as i32, RegisterType::Flag)
    } else if key < UNIFORM_PREDS_BASE {
        Register::new((key - UNIFORMS_BASE) as i32, RegisterType::Uniform)
    } else if key < SHADOWS_BASE {
        Register::new(
            (key - UNIFORM_PREDS_BASE) as i32,
            RegisterType::UniformPredicate,
        )
    } else {
        Register::new((key - SHADOWS_BASE) as i32, RegisterType::Shadow)
    }
}
