# Outlast 2 (0100DE70085E8000): the rewriter's patches of this game's own builds. dm/tools/patch_nso.py loads every profile's patches.py and applies those of a module's NSO build ID;
# CUTS, OBS and FRAME_STEP as described there ("Registered patches"). Patches of Nintendo SDK module builds are in dm/tools/sdk_patches.py
_OBS_UE_MALLOC = 21   # OBS_UE_MALLOC in dm/host/dm.h

CUTS = {
  # Outlast 2 1.0.0 (v0) main: the engine's UE3 allocator vtable is main+0x34cbda0 (25 slots, 32-bit sizes, FMallocAnsi layout:
  # Malloc slot 2 at +0x10, Realloc 3, Free 4, QuantizeSize 1, GetAllocationSize 14; slot 0 Exec is mov w0, wzr; ret at main+0xf6b150).
  # GCreateMalloc (main+0xf6634c) allocates an 8-byte object (main+0xf66358), writes the guest vtable into it
  # (main+0xf66368), then stores the object in GMalloc (main+0xf66374). Cut the vtable store: the host puts its own
  # vtable in the object at the observation gate on the GMalloc store, where x0 is the object. Without it the first
  # frame passes a garbage render object to nvnBufferGetAddress (2026-12-09 run: buf=0x350030007c, SIGSEGV in
  # buf_pool reading [buf+8]); on Outlast: Bundle of Terror the guest allocator likewise returns NULL for ordinary
  # allocations at the first frame, which crashes the boot.
  'f18acda7a11cb2875beda73d69d915a1': [
    (0xf66368, '080000f9', '1f2003d5', 'UE3 allocator: str x8, [x0] (guest vtable into the GMalloc object) → nop; the host installs its own at the gate'),
    # Workaround (open): after the GMalloc cut the first frame still crashes in this chunk walk (main+0xf3a5c0,
    # 2026-12-09 retest): the chunk's buffer field at +0x1c0 is null (the guest allocator had left it garbage,
    # which crashed the host's nvnBufferGetAddress instead), nvnBufferGetAddress returns 0 for it, and the walk
    # then dereferences the null wrapper ([x8], [x8+0x18]). Zero the two loads so the tail call gets a null pool
    # pointer instead; the cause (why the chunk has no buffer at the first frame) is not known, as on Outlast.
    (0xf3a5bc, 'a8e240f9', 'e8031faa', 'null chunk buffer: ldr x8, [x21, #0x1c0] → mov x8, xzr (workaround, open)'),
    (0xf3a5c0, '080540f9', 'e8031faa', 'null chunk buffer: ldr x8, [x8, #8] → mov x8, xzr (workaround, open)'),
    (0xf3a5c4, '010d40f9', 'e1031faa', 'null chunk buffer: ldr x1, [x8, #0x18] → mov x1, xzr (workaround, open)'),
    # 60 fps (30 on the Switch). Two caps hold it at 30:
    # (1) UE3's tick limiter: appUpdateTimeAndHandleMaxTickRate (main+0xf683b4) calls the engine's
    #     GetMaxTickRate virtual and sleeps out 1/rate minus the elapsed delta when the rate is
    #     positive. UGameEngine::GetMaxTickRate (main+0x6203fc) returns the MaxTickRate config
    #     float at [this+0x814] while the limit flag at [GSystemSettings+0x468] is set, else 0.
    #     The body below is rewritten to return the constant 60.0f in the enabled case and 0.0f
    #     in the disabled case (the original ret at main+0x620418 is kept): cmp/csel on the same
    #     flag word, with 0x42700000 the bits of 60.0f loaded by one movz (its low half is zero).
    #     60.0f is not an AArch64 floating-point immediate (the largest is 30.0), hence the
    #     integer bits through w9 and fmov s0, w9.
    (0x620408, '68000034', '1f010071', 'MaxTickRate (60 fps): cbz w8, #+0x18 (limit flag in GSystemSettings+0x468) → cmp w8, #0'),
    (0x62040c, '001448bd', '094ea852', 'MaxTickRate (60 fps): ldr s0, [x0, #0x814] (the MaxTickRate config float) → mov w9, #0x42700000 (60.0f bits)'),
    (0x620410, 'c0035fd6', 'e903891a', 'MaxTickRate (60 fps): ret → csel w9, wzr, w9, eq (limit off → 0.0f bits, on → 60.0f bits)'),
    (0x620414, 'e003271e', '2001271e', 'MaxTickRate (60 fps): fmov s0, wzr → fmov s0, w9'),
    # (2) The Switch RHI's present interval: both present paths compute the interval from the
    #     fullscreen-movie state (GFullScreenMovie through its vtable +0xb8; 2 when there is no
    #     movie or the check returns 0, 1 only on the other branch) and ask the window for it
    #     every frame: FSwitchNVNViewport::PresentBackBuffer (main+0xf465a8, interval in w21)
    #     and FSwitchNVNRHI::EndDrawingViewport (main+0xf46844, interval in w22), through the
    #     NVN CPP slots for nvnWindowGet/SetPresentInterval (the builder setter is never called:
    #     window creation in FSwitchNVNViewport's constructor uses only the defaults, device,
    #     native window and textures). Each of the four words becomes mov <reg>, #1, so the ask
    #     is interval 1 on every path. The game steps by the real elapsed time
    #     appUpdateTimeAndHandleMaxTickRate recomputes from nn::os::GetSystemTick (the smoothing
    #     block in FEngineLoop::Tick only maintains GAverageMS/GAverageFPS), so 60 fps does not
    #     double the game speed; there is no fixed 1/30 step to halve. The profile's
    #     present_interval display + fps_limit 60 (game.tsv) keep the host presenting every
    #     display tick at up to 60.
    (0xf465e0, '1515881a', '35008052', 'present interval (60 fps): cinc w21, w8, eq → mov w21, #1 (PresentBackBuffer: the movie check returning 0 gave 2)'),
    (0xf465e8, 'f5031f32', '35008052', 'present interval (60 fps): mov w21, #2 → mov w21, #1 (PresentBackBuffer with no fullscreen movie)'),
    (0xf46948, '1615881a', '36008052', 'present interval (60 fps): cinc w22, w8, eq → mov w22, #1 (EndDrawingViewport: the movie check returning 0 gave 2)'),
    (0xf46950, 'f6031f32', '36008052', 'present interval (60 fps): mov w22, #2 → mov w22, #1 (EndDrawingViewport with no fullscreen movie)'),
  ],
}

OBS = {
  'f18acda7a11cb2875beda73d69d915a1': [
    (0xf66374, _OBS_UE_MALLOC | 0 << 8, 'f9000100', 'GMalloc setup: str x0, [x8] stores the 8-byte allocator object; x0 is the object (hle_uemalloc.c obj_made)'),
  ],
}

# How general each patch is and could be (dm/tools/docs_patches.py "Binding", listed in docs/agents/game-patches.md): what, its binding now, the loosest it could have (goal),
# purpose, why; blocked or kept: why the gap stays open (cannot close yet, or left open on purpose); checked: what was checked on game files (else a judgement)
BINDING = [
    {'what': "UE3's GMalloc setup cut and the host allocator in (hle_uemalloc.c)", 'now': 'build', 'goal': 'game', 'purpose': 'address space',
     'why': 'Outlast 2 inlines the allocator setup into GCreateMalloc and its UE3 vtable has no Binned3 name for the engine-wide discovery (ue_malloc.py)'},
    {'what': '60 fps: UGameEngine::GetMaxTickRate returns 60 when the frame limit is on, and the present interval computed in PresentBackBuffer and EndDrawingViewport is 1',
     'now': 'build', 'goal': 'game', 'purpose': 'frame rate',
     'why': "UE3's own limiter and the Switch RHI's present paths in this build: appUpdateTimeAndHandleMaxTickRate sleeps out 1/GetMaxTickRate, UGameEngine::GetMaxTickRate returns the MaxTickRate config float at +0x814 while GSystemSettings+0x468 enables limiting (else 0), and both present paths ask nvnWindowSetPresentInterval for 2 on the normal path (1 only on the fullscreen-movie branch); the tick delta is real elapsed time, so 60 keeps the game speed, with no fixed 1/30 step to halve. 60 fps is also the profile's present_interval display + fps_limit 60 in game.tsv",
     'checked': 'disassembled UGameEngine::GetMaxTickRate (main+0x6203fc), appUpdateTimeAndHandleMaxTickRate (+0xf683b4, the GetMaxTickRate virtual at vtable +0x278 and its sleep path), FEngineLoop::Tick (+0xf6aa50: the delta comes from real time and the 0.75/0.25 block only maintains GAverageMS/GAverageFPS), FSwitchNVNViewport::PresentBackBuffer (+0xf465a8) and FSwitchNVNRHI::EndDrawingViewport (+0xf46844), and the NVN CPP slot uses (nvn_slots_got.py on nvnLoadCPPProcs: the builder present-interval setter has no use sites, get/set are used only in those two present blocks) in 1.0.0 main f18acda7a11cb2875beda73d69d915a1. On-device check pending'},
]
