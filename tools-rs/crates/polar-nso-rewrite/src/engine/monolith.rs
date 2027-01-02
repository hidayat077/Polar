//! Monolith Soft structural detectors (`monolith_fps` and `monolith_region` ports).

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use crate::capstone::Arm64Disasm;
use crate::code;
use crate::engine::ue::{adrp_page, plt_stubs, rd_i32, rd_u32};
use crate::loader_census;
use crate::match_ir::{Cut, MatchError, MatchImage};

const RET: u32 = 0xd65f_03c0;
const PERIOD: u32 = 0x3c88_8889;
const MARGIN: u32 = 0x3f7f_3b64;

const MOV_X0_60G: u32 = 0xd2c0_01e0;
const MOV_W1_1: u32 = 0x5280_0021;
const MOV_W2_WZR: u32 = 0x2a1f_03e2;

fn adrp(w: u32, pc: usize) -> Option<(u32, usize)> {
    if (w & 0x9f00_0000) == 0x9000_0000 {
        Some((w & 31, adrp_page(w, pc) as usize))
    } else {
        None
    }
}

fn ldr64(w: u32) -> Option<(u32, u32, usize)> {
    if (w & 0xffc0_0000) == 0xf940_0000 {
        Some((w & 31, (w >> 5) & 31, (((w >> 10) & 0xfff) * 8) as usize))
    } else {
        None
    }
}

fn got_refs(
    img: &[u8],
    start: usize,
    end: usize,
    relocs: &BTreeMap<usize, usize>,
    md: &mut Arm64Disasm,
) -> BTreeSet<usize> {
    let mut pages: HashMap<u32, usize> = HashMap::new();
    let mut refs = BTreeSet::new();
    let mut pc = start;
    while pc + 4 <= end {
        let word = rd_u32(img, pc);
        let Some(ins) = md.disasm_word(word, pc as u64) else {
            pc += 4;
            continue;
        };
        let p = adrp(word, pc);
        let ld = ldr64(word);
        if let Some((_, rn, off)) = ld {
            if let Some(&pg) = pages.get(&rn) {
                if let Some(&tgt) = relocs.get(&(pg + off)) {
                    refs.insert(tgt);
                }
            }
        }
        for &r in &ins.regs_write {
            let nm = md.reg_name(r);
            if let Some(rest) = nm.strip_prefix('x').or_else(|| nm.strip_prefix('w')) {
                if let Ok(n) = rest.parse::<u32>() {
                    pages.remove(&n);
                }
            }
        }
        if let Some((rd, pg)) = p {
            pages.insert(rd, pg);
        }
        match ins.mnemonic.as_str() {
            "bl" | "blr" => {
                for r in 0..19 {
                    pages.remove(&r);
                }
            }
            "b" | "br" | "ret" => pages.clear(),
            _ => {}
        }
        pc += 4;
    }
    refs
}

fn setter_fields(
    img: &[u8],
    start: usize,
    end: usize,
    relocs: &BTreeMap<usize, usize>,
) -> std::result::Result<(usize, usize), String> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Val {
        Page(usize),
        Addr(usize),
        Read(usize),
        Input0,
    }
    let mut values: HashMap<u32, Val> = HashMap::new();
    let mut writes: Vec<(usize, Option<Val>)> = Vec::new();
    let mut at = start;
    while at < end {
        let word = rd_u32(img, at);
        if let Some((rd, pg)) = adrp(word, at) {
            values.insert(rd, Val::Page(pg));
            at += 4;
            continue;
        }
        if let Some((rt, rn, off)) = ldr64(word) {
            let Some(Val::Page(pg)) = values.get(&rn).copied() else {
                return Err("setter has no GOT address".to_owned());
            };
            let Some(&tgt) = relocs.get(&(pg + off)) else {
                return Err("setter GOT slot has no relative relocation".to_owned());
            };
            values.insert(rt, Val::Addr(tgt));
            at += 4;
            continue;
        }
        if (word & 0xffc0_0000) == 0xb940_0000 {
            let rn = (word >> 5) & 31;
            let Some(Val::Addr(addr)) = values.get(&rn).copied() else {
                return Err("setter does not read the interval directly".to_owned());
            };
            if ((word >> 10) & 0xfff) != 0 {
                return Err("setter does not read the interval directly".to_owned());
            }
            values.insert(word & 31, Val::Read(addr));
            at += 4;
            continue;
        }
        if (word & 0xffc0_0000) == 0xb900_0000 {
            let rn = (word >> 5) & 31;
            let Some(Val::Addr(addr)) = values.get(&rn).copied() else {
                return Err("setter does not write the interval directly".to_owned());
            };
            if ((word >> 10) & 0xfff) != 0 {
                return Err("setter does not write the interval directly".to_owned());
            }
            let rt = word & 31;
            let src = if rt == 0 {
                Some(Val::Input0)
            } else {
                values.get(&rt).copied()
            };
            writes.push((addr, src));
            at += 4;
            continue;
        }
        if word == RET && at == end - 4 {
            at += 4;
            continue;
        }
        return Err("setter contains an unreviewed operation".to_owned());
    }
    if writes.len() != 2
        || writes[0].1 != Some(Val::Input0)
        || writes[1].1 != Some(Val::Read(writes[0].0))
    {
        return Err("setter does not save the old interval".to_owned());
    }
    let current = writes[0].0;
    let previous = writes[1].0;
    if previous != current + 4 {
        return Err("previous interval is not beside the current one".to_owned());
    }
    Ok((current, previous))
}

fn raw_setter_candidates(module: &MatchImage<'_>) -> Vec<usize> {
    let img = module.image;
    let n_words = module.text_end / 4;
    let w_at = |i: usize| rd_u32(img, i * 4);
    let mut out = Vec::new();
    for (&s, &e) in &module.functions {
        if e.saturating_sub(s) != 32 {
            continue;
        }
        let i = s / 4;
        if i + 8 > n_words {
            continue;
        }
        if w_at(i + 7) == RET
            && (w_at(i + 4) & 0xffc0_0000) == 0xb940_0000
            && (w_at(i + 5) & 0xffc0_001f) == 0xb900_0000
            && (w_at(i + 6) & 0xffc0_0000) == 0xb900_0000
        {
            let adrps = (0..4)
                .filter(|&k| adrp(w_at(i + k), (i + k) * 4).is_some())
                .count();
            let ldrs = (0..4).filter(|&k| ldr64(w_at(i + k)).is_some()).count();
            if adrps == 2 && ldrs == 2 {
                out.push(s);
            }
        }
    }
    out
}

fn literal_addr(img: &[u8], page_at: usize, load_at: usize) -> Option<usize> {
    let (pr, pg) = adrp(rd_u32(img, page_at), page_at)?;
    let word = rd_u32(img, load_at);
    if (word & 0xffc0_0000) != 0xbd40_0000 || ((word >> 5) & 31) != pr {
        return None;
    }
    Some(pg + (((word >> 10) & 0xfff) * 4) as usize)
}

fn is_period_fn(module: &MatchImage<'_>, start: usize, ro_off: usize, data_off: usize) -> bool {
    let end = module.functions.get(&start).copied().unwrap_or(start);
    let size = end.saturating_sub(start);
    if size == 16 && start + 16 <= module.image.len() {
        let a = rd_u32(module.image, start);
        let b = rd_u32(module.image, start + 4);
        let c = rd_u32(module.image, start + 8);
        let d = rd_u32(module.image, start + 12);
        if (a & 0xffe0_0000) == 0x5280_0000
            && (b & 0xffe0_0000) == 0x72a0_0000
            && (a & 31) == (b & 31)
            && c == (0x1e27_0000 | ((a & 31) << 5))
            && d == RET
        {
            return (((a >> 5) & 0xffff) | (((b >> 5) & 0xffff) << 16)) == PERIOD;
        }
    }
    if size == 12 && start + 12 <= module.image.len() {
        let b = rd_u32(module.image, start + 4);
        let c = rd_u32(module.image, start + 8);
        if (b & 31) == 0 && c == RET {
            if let Some(lit) = literal_addr(module.image, start, start + 4) {
                return ro_off <= lit && lit + 4 <= data_off && rd_u32(module.image, lit) == PERIOD;
            }
        }
    }
    false
}

fn wait_rodata_floats(
    img: &[u8],
    start: usize,
    end: usize,
    ro_off: usize,
    data_off: usize,
    md: &mut Arm64Disasm,
) -> Vec<u32> {
    let mut pages: HashMap<u32, usize> = HashMap::new();
    let mut vals = Vec::new();
    let mut pc = start;
    while pc + 4 <= end {
        let w = rd_u32(img, pc);
        let Some(ins) = md.disasm_word(w, pc as u64) else {
            pc += 4;
            continue;
        };
        let p = adrp(w, pc);
        if (w & 0xffc0_0000) == 0xbd40_0000 {
            if let Some(&pg) = pages.get(&((w >> 5) & 31)) {
                let va = pg + (((w >> 10) & 0xfff) * 4) as usize;
                if ro_off <= va && va + 4 <= data_off {
                    vals.push(rd_u32(img, va));
                }
            }
        }
        for &r in &ins.regs_write {
            let nm = md.reg_name(r);
            if let Some(rest) = nm.strip_prefix('x').or_else(|| nm.strip_prefix('w')) {
                if let Ok(n) = rest.parse::<u32>() {
                    pages.remove(&n);
                }
            }
        }
        if let Some((rd, pg)) = p {
            pages.insert(rd, pg);
        }
        match ins.mnemonic.as_str() {
            "bl" | "blr" => {
                for r in 0..19 {
                    pages.remove(&r);
                }
            }
            "b" | "br" | "ret" => pages.clear(),
            _ => {}
        }
        pc += 4;
    }
    vals
}

fn is_duration_getter(module: &MatchImage<'_>, start: usize) -> bool {
    let end = module.functions[&start];
    let sz = end.saturating_sub(start);
    if !(0x24..=0x100).contains(&sz) {
        return false;
    }
    let img = module.image;
    let lim = end.min(module.text_end);
    let any_w = |p: fn(u32) -> bool| (start..lim).step_by(4).any(|pc| p(rd_u32(img, pc)));
    let has_blr = any_w(|w| (w & 0xffff_fc1f) == 0xd63f_0000);
    let has_scvtf = any_w(|w| matches!(w & 0xffff_fc00, 0x1e22_0000 | 0x5e21_d800));
    let has_fmul_s0 = any_w(|w| (w & 0xffe0_fc1f) == 0x1e20_0800);
    let has_fdiv_or_ucvtf =
        any_w(|w| (w & 0xffe0_fc00) == 0x1e20_1800 || (w & 0xffff_fc00) == 0x1e23_0000);
    let has_two = any_w(|w| w == 0x1e20_2800)
        || (any_w(|w| (w & 0xffff_ffe0) == 0x1e20_1000)
            && any_w(|w| (w & 0xffe0_0c00) == 0x1e20_0c00));
    has_blr && has_scvtf && has_fmul_s0 && has_two && !has_fdiv_or_ucvtf
}

/// Port of `monolith_fps.find(img, text_end, ro_off, data_off)`.
pub fn find_fps(
    img: &[u8],
    text_end: usize,
    ro_off: usize,
    data_off: usize,
) -> (Option<usize>, String) {
    let Ok(module) = MatchImage::new(img, text_end) else {
        return (
            None,
            "no Monolith frame interval (no complete function boundaries)".to_owned(),
        );
    };
    let raw_setters = raw_setter_candidates(&module);
    if raw_setters.is_empty() {
        return (None, "no Monolith frame interval".to_owned());
    }
    let relocs: BTreeMap<usize, usize> = loader_census::got_values(img)
        .into_iter()
        .map(|(k, v)| (k as usize, v as usize))
        .collect();
    let period_fns: BTreeSet<usize> = module
        .functions
        .iter()
        .filter_map(|(&s, &e)| {
            if matches!(e.saturating_sub(s), 12 | 16) && is_period_fn(&module, s, ro_off, data_off)
            {
                Some(s)
            } else {
                None
            }
        })
        .collect();
    let vtable_waits: Vec<usize> = relocs
        .iter()
        .filter_map(|(&slot, &tgt)| {
            if slot >= ro_off + 24
                && module.functions.contains_key(&tgt)
                && relocs
                    .get(&(slot - 24))
                    .is_some_and(|p| period_fns.contains(p))
            {
                Some(tgt)
            } else {
                None
            }
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let mut valid_setters = Vec::new();
    let mut setter_errors = Vec::new();
    for s in raw_setters {
        match setter_fields(img, s, module.functions[&s], &relocs) {
            Ok((cur, prev)) => valid_setters.push((s, cur, prev)),
            Err(e) => setter_errors.push(e),
        }
    }
    if valid_setters.is_empty() {
        if !vtable_waits.is_empty() {
            return (
                None,
                format!(
                    "[RED] Monolith frame interval: {}",
                    setter_errors.join("; ")
                ),
            );
        }
        return (None, "no Monolith frame interval".to_owned());
    }
    if valid_setters.len() != 1 {
        return (
            None,
            format!(
                "[RED] Monolith frame interval: {} interval setters",
                valid_setters.len()
            ),
        );
    }
    let (setter, current, previous) = valid_setters[0];
    if (current & 3) != 0 || current < data_off || current + 8 > img.len() {
        return (
            None,
            "[RED] Monolith frame interval: interval pair is outside writable module data"
                .to_owned(),
        );
    }
    for off in [current, previous] {
        let v = rd_i32(img, off);
        if !(-1..=4).contains(&v) {
            return (
                None,
                "[RED] Monolith frame interval: interval pair has unexpected initial values"
                    .to_owned(),
            );
        }
    }
    if vtable_waits.is_empty() {
        return (
            None,
            "[RED] Monolith frame interval: wait has no context vtable with a 1/60 period"
                .to_owned(),
        );
    }
    if vtable_waits.len() != 1 {
        return (
            None,
            format!(
                "[RED] Monolith frame interval: {} matching waits",
                vtable_waits.len()
            ),
        );
    }
    let wait = vtable_waits[0];
    let Ok(mut md) = Arm64Disasm::new(true) else {
        return (
            None,
            "[RED] Monolith frame interval: capstone error".to_owned(),
        );
    };
    let wait_refs = got_refs(img, wait, module.functions[&wait], &relocs, &mut md);
    if !wait_refs.contains(&current) {
        return (
            None,
            "[RED] Monolith frame interval: wait and duration getter do not share the interval and context"
                .to_owned(),
        );
    }
    for lit in wait_rodata_floats(
        img,
        wait,
        module.functions[&wait],
        ro_off,
        data_off,
        &mut md,
    ) {
        if lit != MARGIN {
            return (
                None,
                "[RED] Monolith frame interval: wait margin literal is not 0.997".to_owned(),
            );
        }
    }
    let cur_pages: BTreeSet<usize> = relocs
        .iter()
        .filter_map(|(&slot, &tgt)| {
            if tgt == current {
                Some(slot & !0xfff)
            } else {
                None
            }
        })
        .collect();
    let mut durations = Vec::new();
    for (&s, &e) in &module.functions {
        if s == wait || s == setter || !(0x24..=0x100).contains(&(e.saturating_sub(s))) {
            continue;
        }
        let has_page = (s..e.min(module.text_end))
            .step_by(4)
            .any(|pc| adrp(rd_u32(img, pc), pc).is_some_and(|(_, pg)| cur_pages.contains(&pg)));
        if !has_page || !is_duration_getter(&module, s) {
            continue;
        }
        let refs = got_refs(img, s, e, &relocs, &mut md);
        if refs.len() != 2 || !refs.contains(&current) {
            continue;
        }
        if let Some(&ctx_cand) = refs.iter().find(|&&r| r != current) {
            if wait_refs.contains(&ctx_cand) {
                durations.push((s, ctx_cand));
            }
        }
    }
    if durations.len() != 1 {
        return (
            None,
            format!(
                "[RED] Monolith frame interval: {} duration getters",
                durations.len()
            ),
        );
    }
    let (duration, context) = durations[0];
    if (context & 7) != 0 || context < data_off || context + 8 > img.len() {
        return (
            None,
            "[RED] Monolith frame interval: context pointer is outside writable module data"
                .to_owned(),
        );
    }
    let msg = format!(
        "Monolith frame interval at {current:#x}: setter {setter:#x}, duration {duration:#x}, wait {wait:#x}, context {context:#x}"
    );
    (Some(current), msg)
}

#[inline]
fn branch_target_26(w: u32, pc: usize) -> i64 {
    let imm = (w & 0x03ff_ffff) as i64;
    pc as i64
        + if (imm & (1 << 25)) != 0 {
            imm - (1 << 26)
        } else {
            imm
        } * 4
}

fn callees(
    img: &[u8],
    fn_start: usize,
    text_end: usize,
    fdes: &HashMap<usize, usize>,
) -> Vec<usize> {
    let mut out = Vec::new();
    if let Some(&end) = fdes.get(&fn_start) {
        let mut p = fn_start;
        while p + 4 <= end.min(text_end) {
            let w = rd_u32(img, p);
            if matches!(w & 0xfc00_0000, 0x9400_0000 | 0x1400_0000) {
                let t = branch_target_26(w, p);
                if t >= 0 && (t as usize) < text_end {
                    let tu = t as usize;
                    if !(fn_start <= tu && tu < end) {
                        out.push(tu);
                    }
                }
            }
            p += 4;
        }
        return out;
    }
    let mut p = fn_start;
    let hi = (fn_start + 256 * 4).min(text_end);
    while p + 4 <= hi {
        let w = rd_u32(img, p);
        if matches!(w, RET | 0xd65f_0bff | 0xd65f_0fff) {
            break;
        }
        if (w & 0xfc00_0000) == 0x9400_0000 {
            let t = branch_target_26(w, p);
            if t >= 0 && (t as usize) < text_end {
                out.push(t as usize);
            }
        } else if (w & 0xfc00_0000) == 0x1400_0000 {
            let t = branch_target_26(w, p);
            if t >= 0 && (t as usize) < text_end {
                let tu = t as usize;
                if !(fn_start <= tu && tu < p + 4 + 0x100) {
                    out.push(tu);
                    break;
                }
            }
        }
        p += 4;
    }
    out
}

fn reaches_allocate(
    img: &[u8],
    callee: usize,
    text_end: usize,
    alloc_stubs: &BTreeSet<usize>,
    fdes: &HashMap<usize, usize>,
) -> bool {
    let mut seen = BTreeSet::from([callee]);
    let mut q = VecDeque::from([(callee, 1usize)]);
    while let Some((f, depth)) = q.pop_front() {
        for t in callees(img, f, text_end, fdes) {
            if alloc_stubs.contains(&t) {
                return true;
            }
            if depth < 3 && seen.insert(t) {
                q.push_back((t, depth + 1));
            }
        }
    }
    false
}

fn count_call_sites(img: &[u8], text_end: usize, wrapper: usize) -> usize {
    let callers_of = |tgt: usize| -> Vec<(usize, bool)> {
        let mut out = Vec::new();
        let mut p = 0usize;
        while p + 4 <= text_end {
            let w = rd_u32(img, p);
            if matches!(w & 0xfc00_0000, 0x9400_0000 | 0x1400_0000)
                && branch_target_26(w, p) == tgt as i64
            {
                out.push((p, (w & 0xfc00_0000) == 0x9400_0000));
            }
            p += 4;
        }
        out
    };
    let mut sites = BTreeSet::new();
    let mut visited_thunks = BTreeSet::from([wrapper]);
    let mut queue: VecDeque<(usize, bool)> = callers_of(wrapper).into_iter().collect();
    while let Some((pc, is_bl)) = queue.pop_front() {
        if !is_bl && !visited_thunks.contains(&pc) {
            let up = callers_of(pc);
            if !up.is_empty() {
                visited_thunks.insert(pc);
                queue.extend(up);
                continue;
            }
        }
        sites.insert(pc);
    }
    sites.len().clamp(1, 16)
}

/// Port of `monolith_region.find(img, text_end)`.
pub fn find_region(img: &[u8], text_end: usize) -> (Option<(usize, usize)>, String) {
    let alloc_stubs = plt_stubs(img, text_end, "_ZN2nn2os21AllocateAddressRegionEPmm");
    if alloc_stubs.is_empty() {
        return (None, "no nn::os::AllocateAddressRegion import".to_owned());
    }
    let mut needle = [0u8; 12];
    needle[..4].copy_from_slice(&MOV_X0_60G.to_le_bytes());
    needle[4..8].copy_from_slice(&MOV_W1_1.to_le_bytes());
    needle[8..12].copy_from_slice(&MOV_W2_WZR.to_le_bytes());
    let mut cands = Vec::new();
    let mut pos = 0usize;
    while pos < text_end.min(img.len()) {
        let Some(r) = memchr::memmem::find(&img[pos..text_end.min(img.len())], &needle) else {
            break;
        };
        let at = pos + r;
        pos = at + 1;
        if (at & 3) != 0 || at + 16 > text_end {
            continue;
        }
        let w3 = rd_u32(img, at + 12);
        if (w3 & 0xfc00_0000) != 0x1400_0000 {
            continue;
        }
        let c = branch_target_26(w3, at + 12);
        if c >= 0 && (c as usize) < text_end {
            cands.push((at, c as usize));
        }
    }
    if cands.is_empty() {
        return (None, "no Monolith 60 GB allocator wrapper".to_owned());
    }
    let fdes: HashMap<usize, usize> = code::fde_ranges(img)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(s, e)| {
            let e = e.min(text_end);
            if s < e && (s & 3) == 0 && (e & 3) == 0 {
                Some((s, e))
            } else {
                None
            }
        })
        .collect();
    let mut good = Vec::new();
    let mut bad = Vec::new();
    for (off, callee) in cands {
        if reaches_allocate(img, callee, text_end, &alloc_stubs, &fdes) {
            good.push((off, callee));
        } else {
            bad.push((off, callee));
        }
    }
    if good.len() > 1 {
        let l = good
            .iter()
            .map(|(o, _)| format!("{o:#x}"))
            .collect::<Vec<_>>()
            .join(", ");
        return (
            None,
            format!(
                "[RED] {} Monolith 60 GB allocator wrappers: {l}",
                good.len()
            ),
        );
    }
    let Some(&(off, callee)) = good.first() else {
        let l = bad
            .iter()
            .map(|(o, c)| format!("{o:#x}->{c:#x}"))
            .collect::<Vec<_>>()
            .join(", ");
        return (
            None,
            format!("[RED] Monolith 60 GB allocator wrapper shape, but callee does not reach AllocateAddressRegion: {l}"),
        );
    };
    let count = count_call_sites(img, text_end, off);
    let plural = if count == 1 { "" } else { "s" };
    (
        Some((off, count)),
        format!(
            "Monolith 60 GB allocator wrapper at {off:#x} (callee {callee:#x}, {count} call site{plural})"
        ),
    )
}

/// Port of `monolith_region.locate_compact_region_and_arena(module)`.
pub fn locate_compact_region_and_arena(module: &MatchImage<'_>) -> Result<Vec<Cut>, MatchError> {
    let img = module.image;
    let mut sig = [0u8; 12];
    sig[..4].copy_from_slice(&MOV_X0_60G.to_le_bytes());
    sig[4..8].copy_from_slice(&MOV_W1_1.to_le_bytes());
    sig[8..12].copy_from_slice(&MOV_W2_WZR.to_le_bytes());
    let regions: Vec<usize> = module
        .functions
        .iter()
        .filter_map(|(&s, &e)| {
            if e.saturating_sub(s) == 0x10
                && s + 0x10 <= module.text_end
                && img.get(s..s + 12) == Some(sig.as_slice())
            {
                Some(s)
            } else {
                None
            }
        })
        .collect();
    if regions.len() != 1 {
        return Err(MatchError(format!(
            "expected 1 Monolith 60 GB region setter, found {}",
            regions.len()
        )));
    }
    let region_fn = regions[0];
    let mut sub_hits = Vec::new();
    for (&s, &e) in &module.functions {
        if e.saturating_sub(s) < 8 {
            continue;
        }
        let n_w = (e.min(module.text_end) - s) / 4;
        for i in 0..n_w {
            let w0 = rd_u32(img, s + 4 * i);
            if (w0 & 0xffff_ffe0) != 0xb25f_7be0 {
                continue;
            }
            let reg = w0 & 0x1f;
            let hi = (i + 4).min(n_w);
            if ((i + 1)..hi).any(|j| rd_u32(img, s + 4 * j) == (0xf2bf_ffc0 | reg)) {
                sub_hits.push((s, e, reg));
                break;
            }
        }
    }
    if sub_hits.len() != 1 {
        return Err(MatchError(format!(
            "expected 1 Monolith first-arena bump allocator, found {}",
            sub_hits.len()
        )));
    }
    let (arena_fn, arena_end, sub_reg) = sub_hits[0];
    let hex_le = |w: u32| {
        let b = w.to_le_bytes();
        format!("{:02x}{:02x}{:02x}{:02x}", b[0], b[1], b[2], b[3])
    };
    let patterns = [
        (
            0xb240_83e9u32,
            0xd29f_ffe9u32,
            "first arena bump size, low part: mov x9,#0xffff",
        ),
        (
            0xf2a0_0049u32,
            0xf2a4_0049u32,
            "first arena bump size: 512 MB + 128 KB + 64 KB - 1",
        ),
        (
            0xb25f_7be0 | sub_reg,
            0xb261_83e0 | sub_reg,
            "first arena subtraction, sign extension",
        ),
        (
            0xf2bf_ffc0 | sub_reg,
            0xf2bb_ffc0 | sub_reg,
            "first arena subtraction: -(512 MB + 128 KB)",
        ),
        (
            0xf2c0_0028u32,
            0xf2a4_0048u32,
            "first arena stored capacity: 512 MB + 128 KB",
        ),
    ];
    let mut cuts = vec![Cut {
        offset: region_fn,
        old_hex: "e001c0d2".to_owned(),
        new_hex: "2000c0d2".to_owned(),
        reason: "malloc address region: 60 GB to 4 GB".to_owned(),
    }];
    for (old_w, new_w, reason) in patterns {
        let mut hits = Vec::new();
        let mut p = arena_fn;
        while p + 4 <= arena_end {
            if rd_u32(img, p) == old_w {
                hits.push(p);
            }
            p += 4;
        }
        if hits.len() != 1 {
            return Err(MatchError(format!(
                "expected 1 {} inside arena {arena_fn:#x}, found {}",
                hex_le(old_w),
                hits.len()
            )));
        }
        cuts.push(Cut {
            offset: hits[0],
            old_hex: hex_le(old_w),
            new_hex: hex_le(new_w),
            reason: reason.to_owned(),
        });
    }
    Ok(cuts)
}
