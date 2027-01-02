//! Simple `STUBS` and `MATCH_STUBS` emitters:
//! - The Elder Scrolls V: Skyrim (`01000A10041EA000`)
//! - Ori and the Will of the Wisps (`01008DD013200000`)
//! - Unravel Two (`0100E5D00CC0C000`)
//! - Xenoblade Chronicles X DE (`0100453019AA8000`)
//! - METAL GEAR SOLID: Peace Walker - Master Collection (`010099801C4FA001`)
//! - Kirby's Dream Buffet (`0100A8E016236000`)
//! - Naruto x Boruto Ultimate Ninja Storm Connections (`0100D2D0190A4000`)

use polar_core::{PolarError, Result};

use crate::asm;
use crate::game_patches::primitives::{decode_hex, LabelAsm};
use crate::game_patches::procedural::LocatedPayload;
use crate::patch_nso::emit::StubCtx;

/// Ori and the Will of the Wisps 1.2.1 (`11c33c7c2dbd3c5491841f67495c7ee8`).
pub fn emit_ori_registry_lock(ctx: &mut StubCtx<'_, '_>) -> Result<()> {
    let lock = 0xcb_ebd0i64;
    let unlock = 0xcb_ebe0i64;
    let mutex_site = 0x2_df18usize;
    let slot = ctx.address(mutex_site, None, "stub")? as i64;
    let wrapped: &[(usize, &str, u32, &str)] = &[
        (0x2_d640, "ff4302d1", 0, "insert a layout"),
        (
            0x3_4f80,
            "ffc301d1",
            0,
            "register a layout and its members (main thread)",
        ),
        (0x3_53c0, "f60f1df8", 0, "look up a member (main thread)"),
        (
            0x2_4550,
            "ff0302d1",
            1,
            "apply a program's parameters (render thread, per draw)",
        ),
        (
            0x2_4de0,
            "ffc301d1",
            0,
            "set a constant buffer (render thread)",
        ),
        (
            0x2_d200,
            "ff0302d1",
            0,
            "set several constant buffers (render thread)",
        ),
        (
            0x3_5510,
            "ff0301d1",
            0,
            "write a buffer's values (render thread)",
        ),
        (
            0x2_5110,
            "fc6fbaa9",
            0,
            "move a layout's bound slots (render thread)",
        ),
        (0x2_9330, "083858f9", 0, "reset the layouts' slots"),
        (
            0x2_9120,
            "f40f1ef8",
            1,
            "copy the table into a graphics-job device",
        ),
    ];
    for &(fn_off, first, dev, what) in wrapped {
        ctx.site(fn_off, first, "stub")?;
        let first_bytes = decode_hex(first)?;
        let first_word = u32::from_le_bytes([
            first_bytes[0],
            first_bytes[1],
            first_bytes[2],
            first_bytes[3],
        ]);
        let start = ctx.here();
        let orig = start + 4 * 23;
        ctx.emit(0xb96f_8810 | (dev << 5));
        ctx.emit(asm::cbnzw(16, ctx.here(), orig)?);
        ctx.emit(asm::stp_pre(29, 30, 31, -0x60));
        ctx.emit(0x9100_03fd);
        for i in 0..4i32 {
            ctx.emit(asm::stp(
                2 * i as u32,
                2 * i as u32 + 1,
                31,
                0x10 + 0x10 * i,
            ));
        }
        ctx.emit(asm::adrp(0, ctx.here(), slot)?);
        ctx.emit(asm::ldrx(0, 0, ((slot & 0xfff) / 8) as u32));
        ctx.emit(asm::bl(ctx.here(), lock)?);
        for i in 0..4i32 {
            ctx.emit(asm::ldp(
                2 * i as u32,
                2 * i as u32 + 1,
                31,
                0x10 + 0x10 * i,
            ));
        }
        ctx.emit(asm::bl(ctx.here(), orig)?);
        ctx.emit(asm::strx(0, 31, 2));
        ctx.emit(asm::adrp(0, ctx.here(), slot)?);
        ctx.emit(asm::ldrx(0, 0, ((slot & 0xfff) / 8) as u32));
        ctx.emit(asm::bl(ctx.here(), unlock)?);
        ctx.emit(asm::ldrx(0, 31, 2));
        ctx.emit(asm::ldp_post(29, 30, 31, 0x60));
        ctx.emit(0xd65f_03c0);
        if ctx.here() != orig {
            return Err(PolarError::InvalidInput(
                "Ori registry_lock stub size mismatch".to_owned(),
            ));
        }
        ctx.emit(first_word);
        ctx.emit(asm::b(ctx.here(), (fn_off + 4) as i64)?);
        let br = asm::b(fn_off as i64, start)?;
        let msg = format!(
            "Unity's constant-buffer table: {what} on the shared device under the registry mutex"
        );
        ctx.put(fn_off, &[br], &msg, "stub")?;
    }
    Ok(())
}

/// Unravel Two 1.0.1 (`f04d4fe8bf580369c4a44a810645ece7`).
pub fn emit_unravel_two_particles(ctx: &mut StubCtx<'_, '_>) -> Result<()> {
    let s0 = 0xec40usize;
    ctx.site(s0, "ff4302d1", "stub")?;
    let st0 = ctx.here();
    ctx.emit(0xd102_43ff);
    ctx.emit(0xa900_7fff);
    ctx.emit(asm::b(ctx.here(), (s0 + 4) as i64)?);
    ctx.put(
        s0,
        &[asm::b(s0 as i64, st0)?],
        "particle spawn evaluator: zero uninitialized stack slots [sp, #4..#0xc]",
        "stub",
    )?;

    let s1 = 0x3_7760usize;
    ctx.site(s1, "7f5a20b9", "stub")?;
    let st1 = ctx.here();
    for w in [0xb920_5a7f, 0xf906_327f, 0xf906_367f, 0xb90c_727f] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), (s1 + 4) as i64)?);
    ctx.put(
        s1,
        &[asm::b(s1 as i64, st1)?],
        "particle system constructor: zero uninitialized mBucketCount[0..4] (+0xc60..+0xc73)",
        "stub",
    )?;

    let s2 = 0x4_1a90usize;
    ctx.site(s2, "488300b9", "stub")?;
    let st2 = ctx.here();
    for w in [0x7140_411f, 0x1a88_23e8, 0xb900_8348] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), (s2 + 4) as i64)?);
    ctx.put(
        s2,
        &[asm::b(s2 as i64, st2)?],
        "particle GPU readback: zero bogus live count >= 65536 when compute dispatch is skipped",
        "stub",
    )
}

/// Xenoblade Chronicles X DE (`0100453019AA8000`) `MATCH_STUBS` emitter.
pub fn emit_xcx_camera_step(ctx: &mut StubCtx<'_, '_>, p: &LocatedPayload) -> Result<()> {
    let (Some(Some(interval_fn)), Some(Some(elapsed_fn)), Some(Some(_))) = (
        p.others.get("interval setter"),
        p.others.get("elapsed seconds"),
        p.others.get("clamped task step"),
    ) else {
        return Ok(());
    };
    let interval = ctx.address(*interval_fn, Some(*interval_fn + 8), "stub")? as i64;
    let elapsed = ctx.address(*elapsed_fn, None, "stub")? as i64;
    if (interval & 7) != 0 || (elapsed & 7) != 0 {
        return Err(PolarError::InvalidInput(
            "XCX camera_step GOT addresses not 8-byte aligned".to_owned(),
        ));
    }
    let site = p.base + 0x1ec;
    ctx.site(site, "a8b640bd", "stub")?;
    let start = ctx.here();
    ctx.emit(0xbd40_b6a8);
    ctx.emit(asm::adrp(8, ctx.here(), interval)?);
    ctx.emit(asm::ldrx(8, 8, ((interval & 0xfff) / 8) as u32));
    for w in [
        0xb940_0108,
        0x7100_011f,
        0x5280_0049,
        0x1a88_0128,
        0x5280_0789,
        0x1ac8_0d28,
        0x1e22_0101,
        0x1e2e_1002,
        0x1e21_1841,
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::adrp(8, ctx.here(), elapsed)?);
    ctx.emit(asm::ldrx(8, 8, ((elapsed & 0xfff) / 8) as u32));
    for w in [
        0x1e20_4022,
        0xb400_0048,
        0xbd62_6d02,
        0x1e21_2825,
        0x1e25_2040,
        0x1e22_cca5,
        0x1e21_2040,
        0x1e25_4c22,
        0x1e27_d001,
        0x1e21_0842,
        0x1e22_0908,
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::b(ctx.here(), (site + 4) as i64)?);
    let br = asm::b(site as i64, start)?;
    ctx.put(
        site,
        &[br],
        "camera angular integration: use the game's clamped elapsed frame time [function match]",
        "stub",
    )?;
    ctx.fps_ready = true;
    Ok(())
}

/// METAL GEAR SOLID: Peace Walker (`010099801C4FA001`) `MATCH_STUBS` emitter.
pub fn emit_mgs_pw_sync(ctx: &mut StubCtx<'_, '_>, p: &LocatedPayload) -> Result<()> {
    let (
        Some(Some(wait_fn)),
        Some(Some(_render_fn)),
        Some(Some(sig_ev)),
        Some(Some(wait_ev)),
        Some(Some(clr_ev)),
    ) = (
        p.others.get("wait_render"),
        p.others.get("render_thread"),
        p.others.get("nn_signal_event"),
        p.others.get("nn_wait_event"),
        p.others.get("nn_clear_event"),
    )
    else {
        return Ok(());
    };
    let kick = p.base;
    ctx.site(kick + 0x18, "01501139", "stub")?;
    ctx.site(kick + 0x190, "f44f43a9", "stub")?;
    ctx.site(wait_fn + 0x60, "e00313aaf44f41a9fd7bc2a8", "stub")?;

    let begin = ctx.here();
    ctx.emit(asm::movx(20, 1));
    ctx.emit(asm::ldrx(0, 19, 0x480 / 8));
    ctx.emit(asm::bl(ctx.here(), *wait_ev as i64)?);
    ctx.emit(asm::ldrx(0, 19, 0x480 / 8));
    ctx.emit(asm::bl(ctx.here(), *clr_ev as i64)?);
    ctx.emit(0x3911_5274);
    ctx.emit(asm::b(ctx.here(), (kick + 0x24) as i64)?);

    let end = ctx.here();
    ctx.emit(asm::ldrx(0, 23, 0x2f0 / 8));
    ctx.emit(asm::bl(ctx.here(), *sig_ev as i64)?);
    ctx.emit(asm::ldp(20, 19, 31, 0x30));
    ctx.emit(asm::b(ctx.here(), (kick + 0x194) as i64)?);

    ctx.put(
        kick + 0x18,
        &[asm::b((kick + 0x18) as i64, begin)?],
        "kick_render: wait+clear done event (+0x480) before writing frame state, defer kick (+0x470) [function match]",
        "stub",
    )?;
    ctx.put(
        kick + 0x190,
        &[asm::b((kick + 0x190) as i64, end)?],
        "kick_render: signal RenderThread (+0x470) after set_resolve [function match]",
        "stub",
    )?;
    ctx.put(
        wait_fn + 0x60,
        &[
            asm::ldp(20, 19, 31, 0x10),
            asm::ldp_post(29, 30, 31, 0x20),
            0xd65f_03c0,
        ],
        "wait_render: keep done event (+0x480) signaled while RenderThread is idle [function match]",
        "stub",
    )
}

/// Kirby's Dream Buffet (`0100A8E016236000`) `MATCH_STUBS` emitter.
pub fn emit_dream_buffet_init(ctx: &mut StubCtx<'_, '_>, p: &LocatedPayload) -> Result<()> {
    let (Some(Some(execute)), Some(Some(_runner))) = (
        p.others.get("execute and wait"),
        p.others.get("task runner"),
    ) else {
        return Ok(());
    };
    let add = p.base;
    let exec_addr = *execute as i64;
    ctx.site(add, "ff0302d1", "stub")?;
    ctx.site(*execute, "fd7bbda9", "stub")?;

    let start = ctx.here();
    let mut la = LabelAsm::new(start);
    la.emit_all(&[
        asm::stp_pre(29, 30, 31, -0x20),
        0x9100_03fd,
        asm::strx(0, 31, 2),
    ]);
    la.emit_bl_label("original");
    la.emit_all(&[
        asm::ldrx(0, 31, 2),
        asm::ldrx(8, 0, 0),
        asm::ldrx(8, 8, 0x88 / 8),
        asm::ldrx(9, 8, 2),
    ]);
    la.emit_cbz_x_label(9, "return");
    la.emit_addr_label(10, "method");
    la.label("method loop");
    la.emit_all(&[0x3840_152b, 0x3840_154c, 0x6b0c_017f]);
    la.emit_b_cond_label(1, "return");
    la.emit_cbnz_w_label(11, "method loop");
    la.emit(asm::ldrx(9, 8, 1));
    la.emit_cbz_x_label(9, "return");
    la.emit_all(&[asm::ldur(9, 9, -8), asm::ldrx(9, 9, 1)]);
    la.emit_addr_label(10, "class");
    la.label("class loop");
    la.emit_all(&[0x3840_152b, 0x3840_154c, 0x6b0c_017f]);
    la.emit_b_cond_label(1, "return");
    la.emit_cbnz_w_label(11, "class loop");
    la.emit(asm::ldrx(0, 31, 2));
    la.emit_addr_abs(16, exec_addr);
    la.emit(asm::blr(16));
    la.label("return");
    la.emit_all(&[asm::ldp_post(29, 30, 31, 0x20), 0xd65f_03c0]);
    la.label("original");
    la.emit(0xd102_03ff);
    let add_next = (add + 4) as i64;
    la.emit_fixup(move |pc, _| asm::b(pc, add_next));
    la.emit_cstr_aligned("method", b"InitializeBaseSystem\0");
    la.emit_cstr_aligned("class", b"Scn.Step.Modules\0");
    la.finish(ctx)?;
    ctx.put(
        add,
        &[asm::b(add as i64, start)?],
        "Modules.InitializeBaseSystem: finish its queued initialization before Info/Decor are added [function match]",
        "stub",
    )
}

fn emit_storm_connections(
    ctx: &mut StubCtx<'_, '_>,
    p: &LocatedPayload,
    logo_clock: usize,
    transition_offset: usize,
) -> Result<()> {
    let (Some(Some(startup)), Some(Some(logo)), Some(Some(stage_update)), Some(Some(setter))) = (
        p.others.get("startup"),
        p.others.get("boot logo"),
        p.others.get("stage update"),
        p.others.get("rate setter"),
    ) else {
        return Ok(());
    };
    let clock = logo + logo_clock;
    let cuts: &[(usize, &str, u32, &str)] = &[
        (
            startup + 0x108,
            "810e40b9",
            0x5280_0781,
            "Pass 60 fps to the startup rate setter [function match]",
        ),
        (
            clock,
            "0a00381e",
            0x1e18_fc0a,
            "Accumulate logo time in half ticks [function match]",
        ),
        (
            clock + 0x10,
            "5f01096b",
            0x6b09_055f,
            "Compare the logo duration in half ticks [function match]",
        ),
        (
            clock + 0x44,
            "1f01096b",
            0x6b09_051f,
            "Compare the logo skip delay in half ticks [function match]",
        ),
    ];
    let enter = p.base;
    let leave = stage_update + transition_offset;
    ctx.site(enter, "fe0f1ef8", "stub")?;
    ctx.site(leave, "e0030091", "stub")?;
    for &(off, old, _, _) in cuts {
        ctx.site(off, old, "stub")?;
    }
    let app = ctx.address(startup + 0x20, None, "stub")? as i64;
    let setter_addr = *setter as i64;
    let emit_set_rate = |ctx: &mut StubCtx<'_, '_>, fps: u32| -> Result<()> {
        ctx.emit(asm::stp_pre(0, 30, 31, -16));
        ctx.emit(asm::adrp(0, ctx.here(), app)?);
        ctx.emit(asm::ldrx(0, 0, ((app & 0xfff) / 8) as u32));
        ctx.emit(asm::ldrx(0, 0, 0));
        ctx.emit(0x5280_0001 | (fps << 5));
        ctx.emit(asm::bl(ctx.here(), setter_addr)?);
        ctx.emit(asm::ldp_post(0, 30, 31, 16));
        Ok(())
    };
    let entry = ctx.here();
    emit_set_rate(ctx, 30)?;
    ctx.emit(0xf81e_0ffe);
    ctx.emit(asm::b(ctx.here(), (enter + 4) as i64)?);

    let resume = ctx.here();
    emit_set_rate(ctx, 60)?;
    ctx.emit(asm::addi(0, 31, 0, 0));
    ctx.emit(0xd65f_03c0);

    for &(off, _, word, why) in cuts {
        ctx.put(off, &[word], why, "stub")?;
    }
    ctx.put(
        enter,
        &[asm::b(enter as i64, entry)?],
        "Use 30 fps while selecting a battle stage [function match]",
        "stub",
    )?;
    ctx.put(
        leave,
        &[asm::bl(leave as i64, resume)?],
        "Restore 60 fps after confirming or cancelling stage selection [function match]",
        "stub",
    )
}

pub fn emit_storm_connections_100(ctx: &mut StubCtx<'_, '_>, p: &LocatedPayload) -> Result<()> {
    emit_storm_connections(ctx, p, 0x144, 0xd8)
}

pub fn emit_storm_connections_171(ctx: &mut StubCtx<'_, '_>, p: &LocatedPayload) -> Result<()> {
    emit_storm_connections(ctx, p, 0x164, 0x120)
}

/// The Elder Scrolls V: Skyrim (`01000A10041EA000`) `MATCH_STUBS` emitter.
///
/// Excludes `AsyncFileIOThread` and `InputThread` from Havok's thread listener so late
/// startup notifications cannot fill the 16-entry memory-router table before `SaveLoad thread`.
fn emit_skyrim_havok_startup_threads(
    ctx: &mut StubCtx<'_, '_>,
    p: &LocatedPayload,
    frame_size: u32,
    file_io_ref: usize,
    input_member: u64,
) -> Result<()> {
    const DESCRIPTION: &str = "keep startup input and file I/O outside the Havok router table";
    let (Some(startup), Some(input_init)) = (
        p.others.get("game startup").copied().flatten(),
        p.others
            .get("input singleton initializer")
            .copied()
            .flatten(),
    ) else {
        return Ok(());
    };
    let file_io_slot = ctx.address(startup + file_io_ref, None, "stub")? as i64;
    let input_thread = (ctx.address(input_init + 0x10, None, "stub")? + input_member) as i64;
    let listener = p.base;
    let prologue = asm::subi(31, 31, frame_size, 0);
    let prologue_bytes = prologue.to_le_bytes();
    let prologue_hex = format!(
        "{:02x}{:02x}{:02x}{:02x}",
        prologue_bytes[0], prologue_bytes[1], prologue_bytes[2], prologue_bytes[3]
    );
    ctx.site(listener, &prologue_hex, "stub")?;
    let start = ctx.here();
    let skip = start + 4 * 13;
    ctx.emit(asm::ldrx(8, 1, 0)); // event.thread
    ctx.emit(asm::adrp(9, ctx.here(), file_io_slot)?);
    ctx.emit(asm::ldrx(9, 9, ((file_io_slot & 0xfff) / 8) as u32)); // GOT -> file I/O singleton
    ctx.emit(asm::addi(9, 9, 1, 1));
    ctx.emit(asm::addi(9, 9, 0x310, 0)); // AsyncFileIOThread member at +0x1310
    ctx.emit(asm::cmpr(8, 9));
    ctx.emit(asm::beq(ctx.here(), skip)?);
    ctx.emit(asm::adrp(9, ctx.here(), input_thread)?);
    ctx.emit(asm::addi(9, 9, (input_thread & 0xfff) as u32, 0));
    ctx.emit(asm::cmpr(8, 9));
    ctx.emit(asm::beq(ctx.here(), skip)?);
    ctx.emit(prologue);
    ctx.emit(asm::b(ctx.here(), (listener + 4) as i64)?);
    if ctx.here() != skip {
        return Err(PolarError::InvalidInput(
            "Skyrim havok_startup_threads stub size mismatch".to_owned(),
        ));
    }
    ctx.emit(0x2a1f_03e0); // mov w0, wzr (continue to other listeners)
    ctx.emit(0xd65f_03c0); // ret
    let br = asm::b(listener as i64, start)?;
    ctx.put(listener, &[br], DESCRIPTION, "stub")
}

pub fn emit_skyrim_havok_v0(ctx: &mut StubCtx<'_, '_>, p: &LocatedPayload) -> Result<()> {
    emit_skyrim_havok_startup_threads(ctx, p, 0x50, 0x84, 0x498)
}

pub fn emit_skyrim_havok_11404(ctx: &mut StubCtx<'_, '_>, p: &LocatedPayload) -> Result<()> {
    emit_skyrim_havok_startup_threads(ctx, p, 0x60, 0x88, 0x490)
}

/// The Elder Scrolls V: Skyrim 1.1.404 (`0c0cac3fcf0f0beb9dcf79cb68e30739`).
///
/// Zeroes up to 16 bytes of the shadow-fade uniform vector (`fp_c3[4]`, binding 518, offset
/// `+0x40..+0x4f`) at `main+0xdabfd8` before the loop at `main+0xdac050..+0xdac0d4` writes only
/// `count = *(0x2192c08)+0xc` active lights. Skyrim allocates `fp_c3` from the non-zeroing bump
/// ring allocator (`main+0xc063b8`), so unwritten slots contain stale 4x4 matrix rows that make
/// fragment shader `fd8012272d129cc0` flicker across the viewport whenever `s26 >> 5 > 0`.
pub fn emit_skyrim_shadow_fade_zero(ctx: &mut StubCtx<'_, '_>) -> Result<()> {
    let site = 0xda_bfd8usize;
    ctx.site(site, "299f00f0", "stub")?; // orig: adrp x9, #0x2192000
    let start = ctx.here();
    for w in [
        0xb940_02ca, // ldr  w10, [x22]        cbuf size in bytes
        0xf940_06cb, // ldr  x11, [x22, #8]    cbuf base ptr
        0x8b0a_016b, // add  x11, x11, x10     end = base + size
        0xeb08_017f, // cmp  x11, x8
        0x5400_01e9, // b.ls done (+15 insns)
        0xcb08_016a, // sub  x10, x11, x8      avail = end - x8
        0xf100_415f, // cmp  x10, #16
        0x5400_0063, // b.lo tail (+3 insns)
        0xa900_7d1f, // stp  xzr, xzr, [x8]    zero all 4 floats
        0x1400_000a, // b    done (+10 insns)
        0xf100_115f, // cmp  x10, #4           tail:
        0x5400_0103, // b.lo done (+8 insns)
        0xb900_011f, // str  wzr, [x8]
        0xf100_215f, // cmp  x10, #8
        0x5400_00a3, // b.lo done (+5 insns)
        0xb900_051f, // str  wzr, [x8, #4]
        0xf100_315f, // cmp  x10, #12
        0x5400_0043, // b.lo done (+2 insns)
        0xb900_091f, // str  wzr, [x8, #8]
    ] {
        ctx.emit(w);
    }
    ctx.emit(asm::adrp(9, ctx.here(), 0x219_2000)?); // done: orig adrp x9, #0x2192000
    ctx.emit(asm::b(ctx.here(), (site + 4) as i64)?);
    let br = asm::b(site as i64, start)?;
    ctx.put(
        site,
        &[br],
        "shadow mask: zero fp_c3[4] (up to 16 bytes) before partial active-light fade fill",
        "stub",
    )
}
