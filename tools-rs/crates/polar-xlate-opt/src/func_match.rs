// SPDX-License-Identifier: MIT
//! Maxwell built-in function pattern matcher (`FunctionMatch.cs`).
//!
//! Identifies NVIDIA compiler-generated fragment shader interlock (FSI) helper functions
//! (`FsiGetAddress`, `FsiGetAddressV2`, `FsiIsLastWarpThread`, `FsiBegin`, `FsiEnd`)
//! via expression-tree matching over decoded Maxwell basic blocks.

use std::collections::BTreeMap;

use polar_xlate_decoders::inst_decoders::{
    AtomSize, AvgMode, BoolOp, CacheOpLd, Ccc, IComp, InstBfiI, InstBra, InstCal, InstFloR,
    InstIadd32i, InstIaddC, InstIscaddC, InstIscaddR, InstIsetpR, InstLdg, InstLop32i, InstLopR,
    InstMembar, InstPopcR, InstRed, InstRet, InstS2r, InstShrI, InstVote, InstXmadR, LogicOp,
    LsSize, Membar, PredicateOp, RedOp, SReg, VoteMode, XMode, XmadCop,
};
use polar_xlate_decoders::{
    DecodedFunction, DecodedProgram, FunctionType, InstName, InstOp, InstProps,
};
use polar_xlate_ir::register_consts;

/// Scan all non-main functions in `program` and tag recognized Maxwell FSI helpers
/// (`FunctionType::Unused`, `FunctionType::BuiltInFsiBegin`, `FunctionType::BuiltInFsiEnd`).
pub fn run_pass(program: &mut DecodedProgram) {
    let main_addr = program.main_function().address;
    let fsi_get_addr = pattern_trees::fsi_get_address();
    let fsi_get_addr_v2 = pattern_trees::fsi_get_address_v2();
    let fsi_is_last_warp_thread = pattern_trees::fsi_is_last_warp_thread();
    let fsi_begin = pattern_trees::fsi_begin_pattern();
    let fsi_end = pattern_trees::fsi_end_pattern();

    let mut external_regs = [0u8; 4];
    let mut has_get_address = false;
    let mut matched_get_addr_idx: Option<usize> = None;

    for (idx, function) in program.functions().iter().enumerate() {
        if function.address == main_addr {
            continue;
        }

        let mut external_reg4: u8 = 0;
        let function_tree = build_tree(function);

        if matches_tree(&fsi_get_addr, &function_tree, None) {
            external_regs[1] = function_tree.root_rd(0);
            external_regs[2] = function_tree.root_rd(2);
            external_regs[3] = function_tree.root_rd(1);
            external_reg4 = function_tree.root_rd(3);
        } else if matches_tree(&fsi_get_addr_v2, &function_tree, None) {
            external_regs[1] = function_tree.root_rd(2);
            external_regs[2] = function_tree.root_rd(1);
            external_regs[3] = function_tree.root_rd(0);
            external_reg4 = function_tree.root_rd(3);
        }

        let rz = register_consts::REGISTER_ZERO_INDEX as u8;
        if external_regs[1] != external_regs[2]
            && external_regs[2] != external_regs[3]
            && external_regs[1] != external_regs[3]
            && external_regs[1].wrapping_add(1) != external_regs[2]
            && external_regs[1].wrapping_add(1) != external_regs[3]
            && external_regs[1].wrapping_add(1) == external_reg4
            && external_regs[2] != rz
            && external_regs[3] != rz
            && external_reg4 != rz
        {
            has_get_address = true;
            matched_get_addr_idx = Some(idx);
            break;
        }
    }

    if let Some(idx) = matched_get_addr_idx {
        if let Some(func) = program.functions_mut().get_mut(idx) {
            func.function_type = FunctionType::Unused;
        }
    }

    if !has_get_address {
        return;
    }

    // Collect FSI begin/end matches and caller removals without violating borrow rules.
    let mut fsi_updates: Vec<(usize, FunctionType, u64, u64)> = Vec::new();

    for (idx, function) in program.functions().iter().enumerate() {
        if function.is_compiler_generated() || function.address == main_addr {
            continue;
        }

        let function_tree = build_tree(function);

        if let Some(call_target_addr) = matches_fsi(
            &fsi_begin,
            &fsi_is_last_warp_thread,
            program,
            function,
            &function_tree,
            &mut external_regs,
        ) {
            fsi_updates.push((
                idx,
                FunctionType::BuiltInFsiBegin,
                call_target_addr,
                function.address,
            ));
        } else if let Some(call_target_addr) = matches_fsi(
            &fsi_end,
            &fsi_is_last_warp_thread,
            program,
            function,
            &function_tree,
            &mut external_regs,
        ) {
            fsi_updates.push((
                idx,
                FunctionType::BuiltInFsiEnd,
                call_target_addr,
                function.address,
            ));
        }
    }

    for (idx, fn_type, call_target_addr, caller_addr) in fsi_updates {
        if let Some(func) = program.functions_mut().get_mut(idx) {
            func.function_type = fn_type;
        }
        if let Some(target) = program.get_function_by_address_mut(call_target_addr) {
            target.remove_caller(caller_addr);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TreeNodeType {
    Op,
    Label,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TreeNodeUse {
    node: Option<usize>,
    index: i32,
    inverted: bool,
}

impl TreeNodeUse {
    const fn new(index: i32, node: Option<usize>) -> Self {
        Self {
            node,
            index,
            inverted: false,
        }
    }

    const fn flip(self) -> Self {
        Self {
            node: self.node,
            index: self.index,
            inverted: !self.inverted,
        }
    }
}

#[derive(Debug, Clone)]
struct TreeNode {
    op: InstOp,
    uses: Vec<TreeNodeUse>,
    node_type: TreeNodeType,
    order: u8,
}

impl TreeNode {
    fn label(order: u8) -> Self {
        Self {
            op: InstOp::default(),
            uses: Vec::new(),
            node_type: TreeNodeType::Label,
            order,
        }
    }

    fn op(op: InstOp, order: u8) -> Self {
        Self {
            op,
            uses: Vec::new(),
            node_type: TreeNodeType::Op,
            order,
        }
    }

    #[inline]
    fn get_pd(&self) -> u8 {
        ((self.op.raw_opcode >> 3) & 7) as u8
    }

    #[inline]
    fn get_rd(&self) -> u8 {
        self.op.raw_opcode as u8
    }
}

struct FunctionTree {
    arena: Vec<TreeNode>,
    roots: Vec<usize>,
}

impl FunctionTree {
    fn root_rd(&self, root_idx: usize) -> u8 {
        self.roots
            .get(root_idx)
            .and_then(|&id| self.arena.get(id))
            .map_or(0, TreeNode::get_rd)
    }

    fn root_pd(&self, root_idx: usize) -> u8 {
        self.roots
            .get(root_idx)
            .and_then(|&id| self.arena.get(id))
            .map_or(0, TreeNode::get_pd)
    }
}

fn build_tree(function: &DecodedFunction) -> FunctionTree {
    let mut arena: Vec<TreeNode> = Vec::new();
    let mut roots: Vec<usize> = Vec::new();
    let mut labels: BTreeMap<u64, usize> = BTreeMap::new();

    let mut pred_defs: [Option<TreeNodeUse>; register_consts::PREDS_COUNT as usize] =
        [None; register_consts::PREDS_COUNT as usize];
    let mut gpr_defs: [Option<TreeNodeUse>; register_consts::GPRS_COUNT as usize] =
        [None; register_consts::GPRS_COUNT as usize];

    let pt = register_consts::PREDICATE_TRUE_INDEX as u8;
    let rz = register_consts::REGISTER_ZERO_INDEX as u8;

    let use_pred = |pred_defs: &[Option<TreeNodeUse>],
                    roots: &mut Vec<usize>,
                    pred_index: u8,
                    pred_inv: bool|
     -> TreeNodeUse {
        if pred_index != pt {
            let entry = match pred_defs.get(pred_index as usize).copied().flatten() {
                Some(u) => {
                    if let Some(id) = u.node {
                        if let Some(pos) = roots.iter().position(|&x| x == id) {
                            roots.remove(pos);
                        }
                    }
                    u
                }
                None => TreeNodeUse::new(-(i32::from(pred_index) + 2), None),
            };
            if pred_inv {
                entry.flip()
            } else {
                entry
            }
        } else {
            TreeNodeUse::new(-1, None)
        }
    };

    let use_gpr =
        |gpr_defs: &[Option<TreeNodeUse>], roots: &mut Vec<usize>, reg_index: u8| -> TreeNodeUse {
            if reg_index != rz {
                match gpr_defs.get(reg_index as usize).copied().flatten() {
                    Some(u) => {
                        if let Some(id) = u.node {
                            if let Some(pos) = roots.iter().position(|&x| x == id) {
                                roots.remove(pos);
                            }
                        }
                        u
                    }
                    None => TreeNodeUse::new(-(i32::from(reg_index) + 2), None),
                }
            } else {
                TreeNodeUse::new(-1, None)
            }
        };

    let mut order: u8 = 0;

    for block in function.iter_blocks() {
        if block.predecessors.len() > 1 {
            let label_id = arena.len();
            arena.push(TreeNode::label(order));
            order = order.wrapping_add(1);
            roots.push(label_id);
            labels.insert(block.address, label_id);
        }

        for &op in &block.opcodes {
            let node_order = if is_order_dependent(op.name) {
                order
            } else {
                0
            };
            let mut node = TreeNode::op(op, node_order);

            // Collect operand uses in exact C# order.
            if !op.props.contains(InstProps::NO_PRED) {
                let pred_index = ((op.raw_opcode >> 16) & 7) as u8;
                let pred_inv = (op.raw_opcode & 0x80000) != 0;
                node.uses
                    .push(use_pred(&pred_defs, &mut roots, pred_index, pred_inv));
            }

            if op.props.contains(InstProps::PS) {
                let pred_index = ((op.raw_opcode >> 39) & 7) as u8;
                let pred_inv = (op.raw_opcode & 0x400_0000_0000) != 0;
                node.uses
                    .push(use_pred(&pred_defs, &mut roots, pred_index, pred_inv));
            }

            if op.props.contains(InstProps::RA) {
                let ra = (op.raw_opcode >> 8) as u8;
                node.uses.push(use_gpr(&gpr_defs, &mut roots, ra));
            }

            if op.props.intersects(InstProps::RB | InstProps::RB2) {
                let rb = if op.props.contains(InstProps::RB2) {
                    op.raw_opcode as u8
                } else {
                    (op.raw_opcode >> 20) as u8
                };
                node.uses.push(use_gpr(&gpr_defs, &mut roots, rb));
            }

            if op.props.contains(InstProps::RC) {
                let rc = (op.raw_opcode >> 39) as u8;
                node.uses.push(use_gpr(&gpr_defs, &mut roots, rc));
            }

            if op.name == InstName::Bra {
                if let Some(&label_id) = labels.get(&op.get_absolute_address()) {
                    node.uses.push(TreeNodeUse::new(0, Some(label_id)));
                }
            }

            let node_id = arena.len();
            arena.push(node);

            // Record definitions.
            let mut def_index = 0i32;
            let pd_type = op.props & InstProps::PD_MASK;
            if pd_type != InstProps::NONE {
                let bit = if pd_type == InstProps::PD {
                    Some(3)
                } else if pd_type == InstProps::LPD {
                    Some(48)
                } else if pd_type == InstProps::SPD {
                    Some(30)
                } else if pd_type == InstProps::TPD {
                    Some(51)
                } else if pd_type == InstProps::VPD {
                    Some(45)
                } else {
                    None
                };

                if let Some(bit) = bit {
                    let pred_index = ((op.raw_opcode >> bit) & 7) as u8;
                    if pred_index != pt {
                        if let Some(slot) = pred_defs.get_mut(pred_index as usize) {
                            *slot = Some(TreeNodeUse::new(def_index, Some(node_id)));
                        }
                    }
                    def_index += 1;
                }
            }

            if op.props.contains(InstProps::RD) {
                let rd = op.raw_opcode as u8;
                if rd != rz {
                    if let Some(slot) = gpr_defs.get_mut(rd as usize) {
                        *slot = Some(TreeNodeUse::new(def_index, Some(node_id)));
                    }
                }
            }

            roots.push(node_id);
        }
    }

    FunctionTree { arena, roots }
}

const fn is_order_dependent(name: InstName) -> bool {
    matches!(
        name,
        InstName::Atom
            | InstName::AtomCas
            | InstName::Atoms
            | InstName::AtomsCas
            | InstName::Ld
            | InstName::Ldg
            | InstName::Ldl
            | InstName::Lds
            | InstName::Suatom
            | InstName::SuatomB
            | InstName::SuatomB2
            | InstName::SuatomCas
            | InstName::SuatomCasB
            | InstName::Suld
            | InstName::SuldB
            | InstName::SuldD
            | InstName::SuldDB
    )
}

#[derive(Clone, Copy)]
struct PatternTreeNodeUse {
    node: Option<usize>,
    index: i32,
    inverted: bool,
}

impl PatternTreeNodeUse {
    const fn new(index: i32, node: Option<usize>) -> Self {
        Self {
            node,
            index,
            inverted: false,
        }
    }

    const fn inv(self) -> Self {
        Self {
            node: self.node,
            index: self.index,
            inverted: !self.inverted,
        }
    }
}

struct PatternNode {
    name: InstName,
    matcher: Box<dyn Fn(u64) -> bool>,
    node_type: TreeNodeType,
    order: u8,
    is_imm: bool,
    uses: Vec<PatternTreeNodeUse>,
}

struct PatternTree {
    arena: Vec<PatternNode>,
    roots: Vec<usize>,
}

struct PatternBuilder {
    arena: Vec<PatternNode>,
}

impl PatternBuilder {
    fn new() -> Self {
        Self { arena: Vec::new() }
    }

    fn node(
        &mut self,
        name: InstName,
        matcher: impl Fn(u64) -> bool + 'static,
        node_type: TreeNodeType,
        order: u8,
        is_imm: bool,
    ) -> usize {
        let id = self.arena.len();
        self.arena.push(PatternNode {
            name,
            matcher: Box::new(matcher),
            node_type,
            order,
            is_imm,
            uses: Vec::new(),
        });
        id
    }

    fn add_use(&mut self, node_id: usize, u: PatternTreeNodeUse) -> usize {
        if let Some(n) = self.arena.get_mut(node_id) {
            n.uses.push(u);
        }
        node_id
    }

    fn add_uses(&mut self, node_id: usize, uses: &[PatternTreeNodeUse]) -> usize {
        if let Some(n) = self.arena.get_mut(node_id) {
            n.uses.extend_from_slice(uses);
        }
        node_id
    }

    const fn out(node_id: usize) -> PatternTreeNodeUse {
        PatternTreeNodeUse::new(0, Some(node_id))
    }

    const fn out_at(node_id: usize, index: i32) -> PatternTreeNodeUse {
        PatternTreeNodeUse::new(index, Some(node_id))
    }

    fn finish(self, roots: Vec<usize>) -> PatternTree {
        PatternTree {
            arena: self.arena,
            roots,
        }
    }
}

fn matches_fsi(
    pattern: &PatternTree,
    is_last_warp_thread: &PatternTree,
    program: &DecodedProgram,
    function: &DecodedFunction,
    function_tree: &FunctionTree,
    external_regs: &mut [u8; 4],
) -> Option<u64> {
    let first_block_id = *function.ordered_blocks().first()?;
    let call_op = function.block(first_block_id).last_op();
    if call_op.name != InstName::Cal {
        return None;
    }

    let call_target_addr = call_op.get_absolute_address();
    let call_target = program.get_function_by_address(call_target_addr)?;
    let call_target_tree = build_tree(call_target);
    if !matches_tree(is_last_warp_thread, &call_target_tree, None) {
        return None;
    }

    external_regs[0] = call_target_tree.root_pd(0);
    if matches_tree(pattern, function_tree, Some(external_regs)) {
        Some(call_target_addr)
    } else {
        None
    }
}

fn matches_tree(
    p_tree: &PatternTree,
    c_tree: &FunctionTree,
    external_regs: Option<&[u8; 4]>,
) -> bool {
    if p_tree.roots.len() != c_tree.roots.len() {
        return false;
    }

    for (&p_id, &c_id) in p_tree.roots.iter().zip(c_tree.roots.iter()) {
        if !matches_node(p_tree, p_id, c_tree, c_id, external_regs) {
            return false;
        }
    }

    true
}

fn matches_node(
    p_tree: &PatternTree,
    p_id: usize,
    c_tree: &FunctionTree,
    c_id: usize,
    external_regs: Option<&[u8; 4]>,
) -> bool {
    let (Some(p_node), Some(c_node)) = (p_tree.arena.get(p_id), c_tree.arena.get(c_id)) else {
        return false;
    };

    if p_node.name != c_node.op.name
        || !(p_node.matcher)(c_node.op.raw_opcode)
        || p_node.node_type != c_node.node_type
        || p_node.order != c_node.order
        || p_node.is_imm != c_node.op.props.contains(InstProps::IB)
    {
        return false;
    }

    if p_node.node_type == TreeNodeType::Op {
        if p_node.uses.len() != c_node.uses.len() {
            return false;
        }

        for (&p_use, &c_use) in p_node.uses.iter().zip(c_node.uses.iter()) {
            if p_use.index <= -2 {
                let ext_idx = (-p_use.index - 2) as usize;
                let expected = match external_regs.and_then(|regs| regs.get(ext_idx)) {
                    Some(&reg) => i32::from(reg),
                    None => return false,
                };
                if expected != (-c_use.index - 2) {
                    return false;
                }
            } else if p_use.index != c_use.index {
                return false;
            }

            if p_use.inverted != c_use.inverted || p_use.node.is_some() != c_use.node.is_some() {
                return false;
            }

            if let (Some(pn), Some(cn)) = (p_use.node, c_use.node) {
                if !matches_node(p_tree, pn, c_tree, cn, external_regs) {
                    return false;
                }
            }
        }
    }

    true
}

mod pattern_trees {
    use super::*;

    const PT: PatternTreeNodeUse = PatternTreeNodeUse::new(-1, None);
    const RZ: PatternTreeNodeUse = PatternTreeNodeUse::new(-1, None);

    const fn call_arg(index: i32) -> PatternTreeNodeUse {
        PatternTreeNodeUse::new(-(index + 2), None)
    }

    fn bfi(b: &mut PatternBuilder, imm: i32) -> usize {
        b.node(
            InstName::Bfi,
            move |raw| {
                let op = InstBfiI(raw);
                !op.write_cc() && op.imm20() == imm
            },
            TreeNodeType::Op,
            0,
            true,
        )
    }

    fn bra(b: &mut PatternBuilder) -> usize {
        b.node(
            InstName::Bra,
            |raw| {
                let op = InstBra(raw);
                op.ccc() == Ccc::T && !op.ca()
            },
            TreeNodeType::Op,
            0,
            false,
        )
    }

    fn cal(b: &mut PatternBuilder) -> usize {
        b.node(
            InstName::Cal,
            |raw| {
                let op = InstCal(raw);
                !op.ca() && op.inc()
            },
            TreeNodeType::Op,
            0,
            false,
        )
    }

    fn flo_u32(b: &mut PatternBuilder) -> usize {
        b.node(
            InstName::Flo,
            |raw| {
                let op = InstFloR(raw);
                !op.signed() && !op.sh() && !op.neg_b() && !op.write_cc()
            },
            TreeNodeType::Op,
            0,
            false,
        )
    }

    fn iadd_c(b: &mut PatternBuilder, x: bool, cbuf_slot: i32, cbuf_offset: i32) -> usize {
        b.node(
            InstName::Iadd,
            move |raw| {
                let op = InstIaddC(raw);
                !op.sat()
                    && !op.write_cc()
                    && op.x() == x
                    && op.avg_mode() == AvgMode::NO_NEG
                    && op.cbuf_slot() == cbuf_slot
                    && op.cbuf_offset() == cbuf_offset
            },
            TreeNodeType::Op,
            0,
            false,
        )
    }

    fn iadd32i(b: &mut PatternBuilder, imm: i32) -> usize {
        b.node(
            InstName::Iadd32i,
            move |raw| {
                let op = InstIadd32i(raw);
                !op.sat()
                    && !op.write_cc()
                    && !op.x()
                    && op.avg_mode() == AvgMode::NO_NEG
                    && op.imm32() == imm
            },
            TreeNodeType::Op,
            0,
            false,
        )
    }

    fn iscadd_r(b: &mut PatternBuilder, cc: bool, imm: i32) -> usize {
        b.node(
            InstName::Iscadd,
            move |raw| {
                let op = InstIscaddR(raw);
                op.write_cc() == cc && op.avg_mode() == AvgMode::NO_NEG && op.imm5() == imm
            },
            TreeNodeType::Op,
            0,
            false,
        )
    }

    fn iscadd_c(
        b: &mut PatternBuilder,
        cc: bool,
        imm: i32,
        cbuf_slot: i32,
        cbuf_offset: i32,
    ) -> usize {
        b.node(
            InstName::Iscadd,
            move |raw| {
                let op = InstIscaddC(raw);
                op.write_cc() == cc
                    && op.avg_mode() == AvgMode::NO_NEG
                    && op.imm5() == imm
                    && op.cbuf_slot() == cbuf_slot
                    && op.cbuf_offset() == cbuf_offset
            },
            TreeNodeType::Op,
            0,
            false,
        )
    }

    fn isetp_u32(b: &mut PatternBuilder, comp: IComp) -> usize {
        b.node(
            InstName::Isetp,
            move |raw| {
                let op = InstIsetpR(raw);
                !op.signed() && op.i_comp() == comp && op.bop() == BoolOp::AND
            },
            TreeNodeType::Op,
            0,
            false,
        )
    }

    fn label_node(b: &mut PatternBuilder) -> usize {
        b.node(InstName::Invalid, |_| true, TreeNodeType::Label, 0, false)
    }

    fn lop_r(b: &mut PatternBuilder, neg_b: bool, logic_op: LogicOp) -> usize {
        b.node(
            InstName::Lop,
            move |raw| {
                let op = InstLopR(raw);
                !op.neg_a()
                    && op.neg_b() == neg_b
                    && !op.write_cc()
                    && !op.x()
                    && op.lop() == logic_op
                    && op.predicate_op() == PredicateOp::F
            },
            TreeNodeType::Op,
            0,
            false,
        )
    }

    fn lop32i(b: &mut PatternBuilder, logic_op: LogicOp, imm: i32) -> usize {
        b.node(
            InstName::Lop32i,
            move |raw| {
                let op = InstLop32i(raw);
                !op.neg_a()
                    && !op.neg_b()
                    && !op.x()
                    && !op.write_cc()
                    && op.logic_op() == logic_op
                    && op.imm32() == imm
            },
            TreeNodeType::Op,
            0,
            false,
        )
    }

    fn membar(b: &mut PatternBuilder, kind: Membar) -> usize {
        b.node(
            InstName::Membar,
            move |raw| InstMembar(raw).membar() == kind,
            TreeNodeType::Op,
            0,
            false,
        )
    }

    fn popc(b: &mut PatternBuilder) -> usize {
        b.node(
            InstName::Popc,
            |raw| !InstPopcR(raw).neg_b(),
            TreeNodeType::Op,
            0,
            false,
        )
    }

    fn ret(b: &mut PatternBuilder) -> usize {
        b.node(
            InstName::Ret,
            |raw| InstRet(raw).ccc() == Ccc::T,
            TreeNodeType::Op,
            0,
            false,
        )
    }

    fn s2r(b: &mut PatternBuilder, reg: SReg) -> usize {
        b.node(
            InstName::S2r,
            move |raw| InstS2r(raw).s_reg() == Some(reg),
            TreeNodeType::Op,
            0,
            false,
        )
    }

    fn shr_u32_w(b: &mut PatternBuilder, imm: i32) -> usize {
        b.node(
            InstName::Shr,
            move |raw| {
                let op = InstShrI(raw);
                !op.signed() && !op.brev() && op.m() && op.x_mode() == XMode(0) && op.imm20() == imm
            },
            TreeNodeType::Op,
            0,
            true,
        )
    }

    fn ldg_e(b: &mut PatternBuilder, cache_op: CacheOpLd, size: LsSize, order: u8) -> usize {
        b.node(
            InstName::Ldg,
            move |raw| {
                let op = InstLdg(raw);
                op.e() && op.cache_op() == cache_op && op.ls_size() == size
            },
            TreeNodeType::Op,
            order,
            false,
        )
    }

    fn red_e(b: &mut PatternBuilder, red_op: RedOp, size: AtomSize, order: u8) -> usize {
        b.node(
            InstName::Red,
            move |raw| {
                let op = InstRed(raw);
                op.e() && op.red_op() == red_op && op.red_size() == size
            },
            TreeNodeType::Op,
            order,
            false,
        )
    }

    fn vote(b: &mut PatternBuilder, mode: VoteMode) -> usize {
        b.node(
            InstName::Vote,
            move |raw| InstVote(raw).vote_mode() == mode,
            TreeNodeType::Op,
            0,
            false,
        )
    }

    fn xmad(
        b: &mut PatternBuilder,
        cop: XmadCop,
        psl: bool,
        mrg: bool,
        hilo_a: bool,
        hilo_b: bool,
    ) -> usize {
        b.node(
            InstName::Xmad,
            move |raw| {
                let op = InstXmadR(raw);
                op.xmad_cop() == cop
                    && op.psl() == psl
                    && op.mrg() == mrg
                    && op.hilo_a() == hilo_a
                    && op.hilo_b() == hilo_b
            },
            TreeNodeType::Op,
            0,
            false,
        )
    }

    pub fn fsi_get_address() -> PatternTree {
        let mut b = PatternBuilder::new();
        let affinity_id = s2r(&mut b, SReg::Affinity);
        b.add_use(affinity_id, PT);
        let affinity = PatternBuilder::out(affinity_id);

        let ticket_id = s2r(&mut b, SReg::OrderingTicket);
        b.add_use(ticket_id, PT);
        let ticket = PatternBuilder::out(ticket_id);

        let aff_and = lop32i(&mut b, LogicOp::AND, 0xff);
        b.add_uses(aff_and, &[PT, affinity]);
        let tkt_and = lop32i(&mut b, LogicOp::AND, 0xff);
        b.add_uses(tkt_and, &[PT, ticket]);
        let inner_isc = iscadd_r(&mut b, false, 8);
        b.add_uses(
            inner_isc,
            &[
                PT,
                PatternBuilder::out(aff_and),
                PatternBuilder::out(tkt_and),
            ],
        );
        let r0 = iscadd_c(&mut b, true, 2, 0, 404);
        b.add_uses(r0, &[PT, PatternBuilder::out(inner_isc)]);

        let r1 = shr_u32_w(&mut b, 16);
        b.add_uses(r1, &[PT, ticket]);

        let tkt_hi = lop32i(&mut b, LogicOp::AND, 0xfe00);
        b.add_uses(tkt_hi, &[PT, ticket]);
        let r2 = iadd32i(&mut b, 0x200);
        b.add_uses(r2, &[PT, PatternBuilder::out(tkt_hi)]);

        let r3 = iadd_c(&mut b, true, 0, 405);
        b.add_uses(r3, &[PT, RZ]);

        let r4 = ret(&mut b);
        b.add_use(r4, PT);

        b.finish(vec![r0, r1, r2, r3, r4])
    }

    pub fn fsi_get_address_v2() -> PatternTree {
        let mut b = PatternBuilder::new();
        let affinity_id = s2r(&mut b, SReg::Affinity);
        b.add_use(affinity_id, PT);
        let affinity = PatternBuilder::out(affinity_id);

        let ticket_id = s2r(&mut b, SReg::OrderingTicket);
        b.add_use(ticket_id, PT);
        let ticket = PatternBuilder::out(ticket_id);

        let r0 = shr_u32_w(&mut b, 16);
        b.add_uses(r0, &[PT, ticket]);

        let tkt_hi = lop32i(&mut b, LogicOp::AND, 0xfe00);
        b.add_uses(tkt_hi, &[PT, ticket]);
        let r1 = iadd32i(&mut b, 0x200);
        b.add_uses(r1, &[PT, PatternBuilder::out(tkt_hi)]);

        let tkt_lo = lop32i(&mut b, LogicOp::AND, 0xff);
        b.add_uses(tkt_lo, &[PT, ticket]);
        let bfi_id = bfi(&mut b, 0x808);
        b.add_uses(bfi_id, &[PT, affinity, PatternBuilder::out(tkt_lo)]);
        let r2 = iscadd_c(&mut b, true, 2, 0, 404);
        b.add_uses(r2, &[PT, PatternBuilder::out(bfi_id)]);

        let r3 = iadd_c(&mut b, true, 0, 405);
        b.add_uses(r3, &[PT, RZ]);

        let r4 = ret(&mut b);
        b.add_use(r4, PT);

        b.finish(vec![r0, r1, r2, r3, r4])
    }

    pub fn fsi_is_last_warp_thread() -> PatternTree {
        let mut b = PatternBuilder::new();
        let tk_id = s2r(&mut b, SReg::ThreadKill);
        b.add_use(tk_id, PT);
        let thread_kill = PatternBuilder::out(tk_id);

        let lane_id = s2r(&mut b, SReg::LaneId);
        b.add_use(lane_id, PT);
        let lane = PatternBuilder::out(lane_id);

        let lop_id = lop_r(&mut b, true, LogicOp::PASS_B);
        b.add_uses(lop_id, &[PT, RZ, thread_kill]);
        let isetp_ne = isetp_u32(&mut b, IComp::NE);
        b.add_uses(isetp_ne, &[PT, PT, PatternBuilder::out_at(lop_id, 1), RZ]);
        let vote_any = vote(&mut b, VoteMode::ANY);
        b.add_uses(vote_any, &[PT, PatternBuilder::out(isetp_ne)]);
        let flo = flo_u32(&mut b);
        b.add_uses(flo, &[PT, PatternBuilder::out_at(vote_any, 1)]);
        let r0 = isetp_u32(&mut b, IComp::EQ);
        b.add_uses(r0, &[PT, PT, PatternBuilder::out(flo), lane]);

        let r1 = ret(&mut b);
        b.add_use(r1, PT);

        b.finish(vec![r0, r1])
    }

    pub fn fsi_begin_pattern() -> PatternTree {
        let mut b = PatternBuilder::new();
        let addr_lo = call_arg(1);
        let expected = call_arg(3);

        let high_u16_eq = |b: &mut PatternBuilder, x: PatternTreeNodeUse| -> PatternTreeNodeUse {
            let shr = shr_u32_w(b, 16);
            b.add_uses(shr, &[PT, x]);
            let eq = isetp_u32(b, IComp::EQ);
            b.add_uses(eq, &[PT, PT, PatternBuilder::out(shr), expected]);
            PatternBuilder::out(eq)
        };

        let r0 = cal(&mut b);

        let r1 = ret(&mut b);
        b.add_use(r1, call_arg(0).inv());

        let ldg0 = ldg_e(&mut b, CacheOpLd::CG, LsSize::B32, 0);
        b.add_uses(ldg0, &[PT, addr_lo]);
        let cmp0 = high_u16_eq(&mut b, PatternBuilder::out(ldg0));
        let r2 = ret(&mut b);
        b.add_use(r2, cmp0);

        let r3 = label_node(&mut b);

        let ldg1 = ldg_e(&mut b, CacheOpLd::CG, LsSize::B32, 1);
        b.add_uses(ldg1, &[PT, addr_lo]);
        let cmp1 = high_u16_eq(&mut b, PatternBuilder::out(ldg1));
        let r4 = bra(&mut b);
        b.add_uses(r4, &[cmp1.inv(), PatternBuilder::out(r3)]);

        let r5 = ret(&mut b);
        b.add_use(r5, PT);

        b.finish(vec![r0, r1, r2, r3, r4, r5])
    }

    pub fn fsi_end_pattern() -> PatternTree {
        let mut b = PatternBuilder::new();

        let vote_all = vote(&mut b, VoteMode::ALL);
        b.add_uses(vote_all, &[PT, PT]);
        let vote_result = PatternBuilder::out_at(vote_all, 1);

        let popc_id = popc(&mut b);
        b.add_uses(popc_id, &[PT, vote_result]);
        let popc_result = PatternBuilder::out(popc_id);

        let tk_id = s2r(&mut b, SReg::ThreadKill);
        b.add_use(tk_id, PT);
        let thread_kill = PatternBuilder::out(tk_id);

        let lane_id = s2r(&mut b, SReg::LaneId);
        b.add_use(lane_id, PT);
        let lane = PatternBuilder::out(lane_id);

        let addr_lo = call_arg(1);
        let increment = call_arg(2);

        let r0 = cal(&mut b);

        let r1 = ret(&mut b);
        b.add_use(r1, call_arg(0).inv());

        let r2 = membar(&mut b, Membar::VC);
        b.add_use(r2, PT);

        let tk_ne = isetp_u32(&mut b, IComp::NE);
        b.add_uses(tk_ne, &[PT, PT, thread_kill, RZ]);
        let r3 = ret(&mut b);
        b.add_use(r3, PatternBuilder::out(tk_ne));

        let flo = flo_u32(&mut b);
        b.add_uses(flo, &[PT, vote_result]);
        let is_first = isetp_u32(&mut b, IComp::EQ);
        b.add_uses(is_first, &[PT, PT, PatternBuilder::out(flo), lane]);

        let xm_mid = xmad(&mut b, XmadCop::CFULL, false, true, false, true);
        b.add_uses(xm_mid, &[PT, increment, popc_result, RZ]);
        let xm_lo = xmad(&mut b, XmadCop::CFULL, false, false, false, false);
        b.add_uses(xm_lo, &[PT, increment, popc_result, RZ]);
        let xm_hi = xmad(&mut b, XmadCop::CBCC, true, false, true, true);
        b.add_uses(
            xm_hi,
            &[
                PT,
                increment,
                PatternBuilder::out(xm_mid),
                PatternBuilder::out(xm_lo),
            ],
        );

        let r4 = red_e(&mut b, RedOp::ADD, AtomSize::U32, 0);
        b.add_uses(
            r4,
            &[
                PatternBuilder::out(is_first),
                addr_lo,
                PatternBuilder::out(xm_hi),
            ],
        );

        let r5 = ret(&mut b);
        b.add_use(r5, PT);

        b.finish(vec![r0, r1, r2, r3, r4, r5])
    }
}
