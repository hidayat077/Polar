# Ni no Kuni Wrath of the White Witch (`0100E5600D446000`)

Switch 1.0.2 (v131072), SDK 9.3.1. Level-5 / Engine Software; the Switch build is the engine's **32-bit ARM** build (`nino_ee_lumped.nss`), with NVN. The profile selects ahead-of-time AArch64 translation with `arch 32`: `scripts/pack_android.py` translates each module at pack time (`dm/tools/arm32_thumb.py` + `dm/tools/arm32_xlate.c`) instead of rewriting it with `patch_nso.py`, and the host runs the translated AArch64 (`.tr.bin`) through `dm/host/hle_arm32.c` and the loader's ELF32 path. All of that is backported from upstream nxnative (seedds/nxnative), where this title is already Mac-verified. The 1.0.0 base was checked upstream for the timing code only; the supported build here is v131072 (main `c32b29cb…`, subsdk0 `8c7efbf9…`, sdk `df8e0394…`, the IDs in `game.tsv`).

## Android status

Bring-up (see `readiness.tsv`): the host runtime, pack-time translation and VFS3 shader reader are integrated, but **no Android device run yet** (2026-12-18). Upstream on an Apple M4 Pro played the opening movies and the title sequence at 1280×720 and 60.0 fps, and New Game on Normal reached Motorville, standing outside the shop at a measured 60.0 fps over two 300-frame windows with no red diagnostics; the stock baseline there was 30.0 fps. Combat, later scenes and iOS were not validated upstream (final iOS packages skipped). The host applies the translator's `FPS_CUT_MODE` timing byte at start (`loader.c` `dm_fps_state_apply`, from `fps_target`; `DM_FPS_TARGET` overrides it, 0 or 30 keeps the game's own timing), so the engine runs at its 60 fps interval; these modules have no frame-step state page, and the game keeps its own present interval (`hle_nvn.c` `fps_present_cap`).

## Shaders

The bulk of the shaders live in VFS3 archives in `data.vfs` as PACK assets (a length prefix and a zstd 0.4 frame): the two graphics packs hold 394 and 2,922 GLSLC records, 2,163 unique shaders with the four loose ones in RomFS `shaders/` (`fs_missing.ps`, `fs_texanime.ps`, `vs_missing.vs`, `vs_texanime.vs`). `dm/gfx/tools/vfs3.py` reads those archives for `shader_split.py` (`shader_groups /=root`: everything is the root group); the Android library is built from the split by `vk_android_build.py` like other NVN titles ([Android shader pipeline](../../../android/SHADERS.md#versions)). The split needs a zstd with legacy (v0.4) frame support.

## Frame rate

`fps_target 60` in `game.tsv` names the target; the translator finds the engine's frame-interval load (upstream matched it once at main+0xb52b18 on 1.0.2 and main+0xa20790 on 1.0.0, and exercised both translated selectors on Apple silicon for all 65,536 halfword values: only interval 2 changes, and only when enabled) and emits `FPS_CUT_MODE`. Use `DM_FPS_TARGET=30` for the original timing, including the 60 fps title sequence. Leave `present_interval` at `game`: upstream found forcing display pacing alone doubled the speed of the fade into Motorville (a comparable part took 12 frames at stock 30 fps, 12 with display pacing alone and 24 with the engine at 60 fps).

## Found on this game

- ARM32 vector bit tests at main+0xb512e8 during startup; the title and opening scenes also use VPMIN.F32, VMOV.16 and VRINTM.F32.
- ARM and Thumb interworking: 117 BLX sites call the Thumb function at main+0x15e82c; the translator found 3,032 Thumb instructions, including nine table branches.
- VFS3 archives with PACK assets in `data.vfs` (see [Shaders](#shaders)).
- The first-launch licence and privacy pages are offline pages whose footer buttons enable A only after scrolling to the bottom (B declines); upstream needed synchronous page handling on ARM32 and a movie-callback mutex ownership fix for the opening movies. The Android equivalents are untested.

## Open

- No Android device run yet: the 4 GiB guest-window mapping (`g_guest32_base`), the ELF conversion of `arm32_entry.S`, and the Turnip shader library are all unproven on Android.
- Combat and later scenes are unvalidated upstream (only the opening to Motorville was played).
- iOS embedding of translated modules is not ported (the loader refuses them there with a clear message), and the phone's in-process packer cannot translate (the translator is a compiled tool): PC packs only.
- Host-side direct calls to the guest's `DestroySystemEvent` (audren, the movie codec) are still 64-bit-shaped here; upstream routes its wrapper through `arm32_call`. Untested until a device run exercises the movies.
