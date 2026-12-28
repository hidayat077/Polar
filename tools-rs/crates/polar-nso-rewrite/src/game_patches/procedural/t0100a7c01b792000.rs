//! Minecraft Dungeons II (`0100A7C01B792000`) `MATCH_STUBS` locator & emitter.
//!
//! Locates `UVerifyOfflineLoadoutsAreEntitledState::OnEnter` via Unreal's compiled-in class
//! registration and guards the skin reset loop when `EntitlementsSet` is empty.

use std::collections::BTreeSet;

use polar_core::Result;

use crate::asm;
use crate::engine::ue::{adrp_page, rd_u32};
use crate::game_patches::primitives::{cbnz_x, cmp_w_reg, hex_word_le, ldr_w};
use crate::game_patches::procedural::LocatedPayload;
use crate::match_ir::{signed, MatchError, MatchImage};
use crate::patch_nso::emit::StubCtx;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mcd2Found {
    pub site: usize,
    pub exit: usize,
    pub orig: String,
    pub cnt_reg: u32,
    pub sub_reg: u32,
    pub off_num: u32,
    pub off_free: u32,
}

fn rd_u64(img: &[u8], off: usize) -> u64 {
    let b = img.get(off..off + 8).unwrap_or(&[]);
    if b.len() == 8 {
        u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
    } else {
        0
    }
}

fn adrp_target(w: u32, pc: usize) -> Option<usize> {
    if (w & 0x9f00_0000) == 0x9000_0000 {
        Some(adrp_page(w, pc) as usize)
    } else {
        None
    }
}

fn adr_target(w: u32, pc: usize) -> Option<usize> {
    if (w & 0x9f00_0000) != 0x1000_0000 {
        return None;
    }
    let imm = (((w >> 5) & 0x7ffff) << 2) | ((w >> 29) & 3);
    let t = pc as i64 + signed(imm, 21);
    usize::try_from(t).ok()
}

fn add_imm(w: u32) -> Option<(u32, u32, usize)> {
    if (w & 0xff80_0000) != 0x9100_0000 {
        return None;
    }
    let sh = 12 * ((w >> 22) & 1);
    Some((w & 31, (w >> 5) & 31, (((w >> 10) & 0xfff) << sh) as usize))
}

fn bl_target(w: u32, pc: usize) -> Option<usize> {
    if (w & 0xfc00_0000) != 0x9400_0000 {
        return None;
    }
    let t = pc as i64 + signed(w & 0x03ff_ffff, 26) * 4;
    usize::try_from(t).ok()
}

fn cbz_w(w: u32, pc: usize) -> Option<(u32, usize)> {
    if (w & 0xff00_0000) != 0x3400_0000 {
        return None;
    }
    let t = pc as i64 + signed((w >> 5) & 0x7ffff, 19) * 4;
    Some((w & 31, usize::try_from(t).ok()?))
}

fn mov_x(w: u32) -> Option<(u32, u32)> {
    if (w & 0xffe0_ffe0) != 0xaa00_03e0 {
        return None;
    }
    Some((w & 31, (w >> 16) & 31))
}

fn ldr_w_uoff(w: u32) -> Option<(u32, u32, u32)> {
    if (w & 0xffc0_0000) != 0xb940_0000 {
        return None;
    }
    Some((w & 31, (w >> 5) & 31, ((w >> 10) & 0xfff) * 4))
}

fn cmp_w_reg_dec(w: u32) -> Option<(u32, u32)> {
    if (w & 0xffe0_fc1f) != 0x6b00_001f {
        return None;
    }
    Some(((w >> 5) & 31, (w >> 16) & 31))
}

fn utf16le_nul(s: &str) -> Vec<u8> {
    let mut out: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
    out.extend_from_slice(&[0, 0]);
    out
}

fn find_unique_bytes(
    buf: &[u8],
    start: usize,
    needle: &[u8],
    label: &str,
) -> std::result::Result<usize, MatchError> {
    let hay = buf
        .get(start..)
        .ok_or_else(|| MatchError(format!("{label} not found")))?;
    let rel = memchr::memmem::find(hay, needle)
        .ok_or_else(|| MatchError(format!("{label} not found")))?;
    let pos = start + rel;
    if memchr::memmem::find(&buf[pos + 1..], needle).is_some() {
        return Err(MatchError(format!("{label} is not unique")));
    }
    Ok(pos)
}

fn find_unique_u64(
    buf: &[u8],
    start: usize,
    value: u64,
    label: &str,
) -> std::result::Result<usize, MatchError> {
    let packed = value.to_le_bytes();
    let mut hits = Vec::new();
    let mut pos = start;
    while pos + 8 <= buf.len() {
        let Some(rel) = memchr::memmem::find(&buf[pos..], &packed) else {
            break;
        };
        let idx = pos + rel;
        if idx.is_multiple_of(8) {
            hits.push(idx);
        }
        pos = idx + 1;
    }
    if hits.len() != 1 {
        return Err(MatchError(format!(
            "{label}: found {} pointers (need 1)",
            hits.len()
        )));
    }
    Ok(hits[0])
}

fn scan_func_end(
    img: &[u8],
    text_end: usize,
    start: usize,
    max_insns: usize,
) -> std::result::Result<usize, MatchError> {
    let end = text_end.min(start + max_insns * 4);
    let mut rets = Vec::new();
    let mut pc = start;
    while pc + 4 <= end {
        let w = rd_u32(img, pc);
        if w == 0xd65f_03c0 {
            let nxt = pc + 4;
            rets.push(nxt);
            if nxt + 4 > end {
                return Ok(nxt);
            }
            let nw = rd_u32(img, nxt);
            if nw == 0 || (nw & 0xffff_0000) == 0xd420_0000 {
                return Ok(nxt);
            }
            let mut has_fwd = false;
            let mut bpc = start;
            while bpc < pc {
                let bw = rd_u32(img, bpc);
                let t = if (bw & 0xfc00_0000) == 0x1400_0000 {
                    usize::try_from(bpc as i64 + signed(bw & 0x03ff_ffff, 26) * 4).ok()
                } else if (bw & 0xff00_0010) == 0x5400_0000 || (bw & 0x7e00_0000) == 0x3400_0000 {
                    usize::try_from(bpc as i64 + signed((bw >> 5) & 0x7ffff, 19) * 4).ok()
                } else if (bw & 0x7e00_0000) == 0x3600_0000 {
                    usize::try_from(bpc as i64 + signed((bw >> 5) & 0x3fff, 14) * 4).ok()
                } else {
                    None
                };
                if let Some(target) = t {
                    if nxt <= target && target < end {
                        has_fwd = true;
                        break;
                    }
                }
                bpc += 4;
            }
            if !has_fwd {
                return Ok(nxt);
            }
        }
        pc += 4;
    }
    rets.last()
        .copied()
        .ok_or_else(|| MatchError(format!("no ret found for function at {start:#x}")))
}

fn refs_addr(
    img: &[u8],
    text_end: usize,
    fn_start: usize,
    target_addr: usize,
    depth: u32,
    max_insns: usize,
) -> bool {
    if fn_start >= text_end || !fn_start.is_multiple_of(4) {
        return false;
    }
    let end = scan_func_end(img, text_end, fn_start, max_insns)
        .unwrap_or_else(|_| text_end.min(fn_start + max_insns * 4));
    let mut pages = std::collections::BTreeMap::new();
    let mut callees = Vec::new();
    let mut pc = fn_start;
    while pc + 4 <= end {
        let w = rd_u32(img, pc);
        if let Some(t) = adrp_target(w, pc) {
            pages.insert(w & 31, t);
        } else if let Some(t) = adr_target(w, pc) {
            if t == target_addr {
                return true;
            }
            pages.remove(&(w & 31));
        } else if let Some((d, n, imm)) = add_imm(w) {
            if let Some(&pg) = pages.get(&n) {
                if pg + imm == target_addr {
                    return true;
                }
            }
            if d != n {
                pages.remove(&d);
            }
        } else if let Some(t) = bl_target(w, pc) {
            if t < text_end && !callees.contains(&t) {
                callees.push(t);
            }
            pages.clear();
        } else if w == 0xd65f_03c0 {
            pages.clear();
        }
        pc += 4;
    }
    if depth > 0 {
        for c in callees {
            if refs_addr(img, text_end, c, target_addr, depth - 1, max_insns) {
                return true;
            }
        }
    }
    false
}

fn has_entitlement_offsets(img: &[u8], text_end: usize, fn_start: usize) -> Option<(u32, u32)> {
    let end = scan_func_end(img, text_end, fn_start, 160).ok()?;
    let mut this_reg = None;
    let mut pc = fn_start;
    while pc + 4 <= end.min(fn_start + 12 * 4) {
        if let Some((d, s)) = mov_x(rd_u32(img, pc)) {
            if s == 0 && (19..=28).contains(&d) {
                this_reg = Some(d);
                break;
            }
        }
        pc += 4;
    }
    let tr = this_reg?;
    let mut pairs = BTreeSet::new();
    let mut pc2 = fn_start;
    while pc2 + 12 <= end {
        if let (Some(l1), Some(l2), Some(cmp)) = (
            ldr_w_uoff(rd_u32(img, pc2)),
            ldr_w_uoff(rd_u32(img, pc2 + 4)),
            cmp_w_reg_dec(rd_u32(img, pc2 + 8)),
        ) {
            if l1.1 == tr && l2.1 == tr && cmp == (l1.0, l2.0) && l1.2 < l2.2 && l2.2 < 0x4000 {
                pairs.insert((l1.2, l2.2));
            }
        }
        pc2 += 4;
    }
    if pairs.len() == 1 {
        pairs.into_iter().next()
    } else {
        None
    }
}

fn flags_dead_at(
    md: &mut crate::capstone::Arm64Disasm,
    img: &[u8],
    start: usize,
    end: usize,
) -> bool {
    let mut pc = start;
    while pc + 4 <= end.min(start + 16 * 4) {
        let w = rd_u32(img, pc);
        if bl_target(w, pc).is_some() || w == 0xd65f_03c0 {
            return true;
        }
        let Some(op) = md.disasm_word(w, pc as u64) else {
            return false;
        };
        let m = op.mnemonic.as_str();
        if m.starts_with("b.")
            || matches!(
                m,
                "csel" | "cset" | "csinc" | "csinv" | "csneg" | "ccmp" | "ccmn" | "adc" | "sbc"
            )
        {
            return false;
        }
        if matches!(m, "cmp" | "cmn" | "tst") || m.ends_with('s') {
            return true;
        }
        pc += 4;
    }
    false
}

pub fn locate_verify_offline_skins(
    module: &mut MatchImage<'_>,
) -> std::result::Result<LocatedPayload, MatchError> {
    let img = module.image;
    let text_end = module.text_end;
    let class_str = find_unique_bytes(
        img,
        text_end,
        &utf16le_nul("UVerifyOfflineLoadoutsAreEntitledState"),
        "UVerifyOfflineLoadoutsAreEntitledState string",
    )?;
    let reg_ptr = find_unique_u64(
        img,
        text_end,
        class_str as u64,
        "UVerifyOfflineLoadoutsAreEntitledState registration",
    )?;
    let static_class = rd_u64(img, reg_ptr - 8) as usize;
    if static_class >= text_end || !static_class.is_multiple_of(4) {
        return Err(MatchError(format!(
            "invalid GetPrivateStaticClass address {static_class:#x}"
        )));
    }
    let sc_end = scan_func_end(img, text_end, static_class, 64)?;
    let mut vals: std::collections::BTreeMap<u32, usize> = std::collections::BTreeMap::new();
    let mut ctor_va: Option<usize> = None;
    let mut saw_name = false;
    let mut pc = static_class;
    while pc + 4 <= sc_end {
        let w = rd_u32(img, pc);
        if let Some(t) = adrp_target(w, pc) {
            vals.insert(w & 31, t);
        } else if let Some(t) = adr_target(w, pc) {
            vals.insert(w & 31, t);
        } else if let Some((d, n, imm)) = add_imm(w) {
            if let Some(&v) = vals.get(&n) {
                vals.insert(d, v + imm);
            } else {
                vals.remove(&d);
            }
        } else if (w & 0xffc0_03e0) == 0xa900_03e0 && ((w >> 15) & 0x7f) == 0 {
            let rt2 = (w >> 10) & 31;
            if let Some(&v) = vals.get(&rt2) {
                ctor_va = Some(v);
            }
        } else if (w & 0xffff_ffe0) == 0xf900_07e0 {
            if let Some(&v) = vals.get(&(w & 31)) {
                ctor_va = Some(v);
            }
        } else if bl_target(w, pc).is_some() && vals.get(&1).copied() == Some(class_str + 2) {
            saw_name = true;
        }
        pc += 4;
    }
    let Some(ctor) = ctor_va else {
        return Err(MatchError(
            "could not locate UVerifyOfflineLoadoutsAreEntitledState InternalConstructor"
                .to_owned(),
        ));
    };
    if !saw_name || ctor >= text_end || !ctor.is_multiple_of(4) {
        return Err(MatchError(
            "could not locate UVerifyOfflineLoadoutsAreEntitledState InternalConstructor"
                .to_owned(),
        ));
    }

    let ctor_end = scan_func_end(img, text_end, ctor, 32)?;
    let mut vals2: std::collections::BTreeMap<u32, usize> = std::collections::BTreeMap::new();
    let mut saw_bl = false;
    let mut vtable_va: Option<usize> = None;
    let mut cpc = ctor;
    while cpc + 4 <= ctor_end {
        let w = rd_u32(img, cpc);
        if bl_target(w, cpc).is_some() {
            saw_bl = true;
            vals2.clear();
        } else if let Some(t) = adrp_target(w, cpc) {
            vals2.insert(w & 31, t);
        } else if let Some((d, n, imm)) = add_imm(w) {
            if let Some(&v) = vals2.get(&n) {
                vals2.insert(d, v + imm);
            }
        } else if saw_bl && (w & 0xffc0_0000) == 0xf900_0000 && ((w >> 10) & 0xfff) == 0 {
            if let Some(&vt) = vals2.get(&(w & 31)) {
                if text_end <= vt && vt + 0x40 < img.len() && vt.is_multiple_of(8) {
                    vtable_va = Some(vt);
                }
            }
        }
        cpc += 4;
    }
    let vtable = vtable_va.ok_or_else(|| {
        MatchError("could not locate UVerifyOfflineLoadoutsAreEntitledState vtable".to_owned())
    })?;

    let valorie_str = find_unique_bytes(
        img,
        text_end,
        b"SW.Skin.Valorie\0",
        "SW.Skin.Valorie string",
    )?;
    let ent_sub_str = find_unique_bytes(
        img,
        text_end,
        &utf16le_nul("DynamicEntitlementsHandlerSubsystem"),
        "DynamicEntitlementsHandlerSubsystem string",
    )?;

    let mut matches: Vec<(usize, Mcd2Found)> = Vec::new();
    let mut seen: BTreeSet<usize> = BTreeSet::new();
    for idx in 0..160usize {
        let off = vtable + idx * 8;
        if off + 8 > img.len() {
            break;
        }
        let fn_addr = rd_u64(img, off) as usize;
        if fn_addr == 0 {
            break;
        }
        if !seen.insert(fn_addr) || fn_addr >= text_end || !fn_addr.is_multiple_of(4) {
            continue;
        }
        let Ok(fn_end) = scan_func_end(img, text_end, fn_addr, 256) else {
            continue;
        };
        let mut saw_ent_sub = false;
        let mut default_skin_pc = None;
        let mut fpc = fn_addr;
        while fpc + 4 <= fn_end {
            if let Some(t) = bl_target(rd_u32(img, fpc), fpc) {
                if !saw_ent_sub && refs_addr(img, text_end, t, ent_sub_str, 0, 96) {
                    saw_ent_sub = true;
                }
                if default_skin_pc.is_none() && refs_addr(img, text_end, t, valorie_str, 1, 96) {
                    default_skin_pc = Some(fpc);
                }
            }
            fpc += 4;
        }
        let Some(ds_pc) = default_skin_pc else {
            continue;
        };
        if !saw_ent_sub {
            continue;
        }
        let mut found_site = None;
        let mut spc = ds_pc + 4;
        while spc + 4 <= fn_end.min(ds_pc + 8 * 4) {
            if let Some((cr, ex)) = cbz_w(rd_u32(img, spc), spc) {
                if spc < ex && ex < fn_end {
                    found_site = Some((spc, ex, cr));
                    break;
                }
            }
            spc += 4;
        }
        let Some((site, exit_at, cnt_reg)) = found_site else {
            continue;
        };
        let mut found_ent = None;
        let mut epc = site + 4;
        while epc + 4 <= exit_at {
            if let Some(t) = bl_target(rd_u32(img, epc), epc) {
                if let Some((on, of)) = has_entitlement_offsets(img, text_end, t) {
                    let mut back = epc;
                    let mut sub_reg = None;
                    while back > site && epc - back <= 16 {
                        back -= 4;
                        if let Some((d, s)) = mov_x(rd_u32(img, back)) {
                            if d == 0 && (19..=28).contains(&s) {
                                sub_reg = Some(s);
                                break;
                            }
                        }
                    }
                    if let Some(sr) = sub_reg {
                        found_ent = Some((epc, sr, on, of));
                        break;
                    }
                }
            }
            epc += 4;
        }
        let Some((ent_call_pc, sub_reg, off_num, off_free)) = found_ent else {
            continue;
        };
        let mut ok = true;
        let mut apc = fn_addr;
        while apc + 4 <= fn_end {
            let Some(op) = module.md.disasm_word(rd_u32(img, apc), apc as u64) else {
                ok = false;
                break;
            };
            let touches_scratch = op
                .regs_read
                .iter()
                .chain(op.regs_write.iter())
                .any(|&r| matches!(module.md.reg_name(r), "x16" | "w16" | "x17" | "w17"));
            if touches_scratch {
                ok = false;
                break;
            }
            if site < apc && apc < ent_call_pc {
                let xname = format!("x{sub_reg}");
                let wname = format!("w{sub_reg}");
                let clob = op
                    .regs_write
                    .iter()
                    .any(|&r| matches!(module.md.reg_name(r), n if n == xname || n == wname));
                if clob {
                    ok = false;
                    break;
                }
            }
            apc += 4;
        }
        if !ok
            || !flags_dead_at(&mut module.md, img, site + 4, fn_end)
            || !flags_dead_at(&mut module.md, img, exit_at, fn_end)
        {
            continue;
        }
        matches.push((
            fn_addr,
            Mcd2Found {
                site: site - fn_addr,
                exit: exit_at - fn_addr,
                orig: hex_word_le(rd_u32(img, site)),
                cnt_reg,
                sub_reg,
                off_num,
                off_free,
            },
        ));
    }
    if matches.len() != 1 {
        return Err(MatchError(format!(
            "expected 1 UVerifyOfflineLoadoutsAreEntitledState::OnEnter match, found {}",
            matches.len()
        )));
    }
    let (base, f) = matches.remove(0);
    Ok(LocatedPayload {
        base,
        mcd2: Some(f),
        ..LocatedPayload::default()
    })
}

pub fn emit_verify_offline_skins(ctx: &mut StubCtx<'_, '_>, p: &LocatedPayload) -> Result<()> {
    let Some(ref f) = p.mcd2 else {
        return Ok(());
    };
    let site = p.base + f.site;
    let exit_at = (p.base + f.exit) as i64;
    ctx.site(site, &f.orig, "stub")?;
    let stub = ctx.here();
    ctx.emit(asm::cbnzw(f.cnt_reg, ctx.here(), ctx.here() + 8)?);
    ctx.emit(asm::b(ctx.here(), exit_at)?);
    ctx.emit(cbnz_x(f.sub_reg, ctx.here(), ctx.here() + 8)?);
    ctx.emit(asm::b(ctx.here(), exit_at)?);
    ctx.emit(ldr_w(16, f.sub_reg, f.off_num));
    ctx.emit(ldr_w(17, f.sub_reg, f.off_free));
    ctx.emit(cmp_w_reg(16, 17));
    ctx.emit(asm::beq(ctx.here(), ctx.here() + 8)? | 1);
    ctx.emit(asm::b(ctx.here(), exit_at)?);
    ctx.emit(asm::b(ctx.here(), (site + 4) as i64)?);
    ctx.put(
        site,
        &[asm::b(site as i64, stub)?],
        "offline skins: skip Valorie reset when dynamic entitlements set is empty [function match]",
        "stub",
    )
}
