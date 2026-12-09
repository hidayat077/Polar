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
]
