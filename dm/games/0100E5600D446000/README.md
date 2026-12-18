# Ni no Kuni Wrath of the White Witch (`0100E5600D446000`)

Switch 1.0.2 (v131072), SDK 9.3.1. Level-5 / Engine Software; the Switch build is the engine's **32-bit ARM** build (`nino_ee_lumped.nss`), with NVN. The profile selects ahead-of-time AArch64 translation with `arch 32`: `scripts/pack_android.py` translates each module at pack time (`dm/tools/arm32_thumb.py` + `dm/tools/arm32_xlate.c`) instead of rewriting it with `patch_nso.py`, and the host runs the translated AArch64 (`.tr.bin`) through `dm/host/hle_arm32.c` and the loader's ELF32 path. All of that is backported from upstream nxnative (seedds/nxnative), where this title is already Mac-verified. The 1.0.0 base was checked upstream for the timing code only; the supported build here is v131072 (main `c32b29cb…`, subsdk0 `8c7efbf9…`, sdk `df8e0394…`, the IDs in `game.tsv`).

## Android status

Runs on Android (realme RMX3371, Snapdragon 870 / Adreno 650, Turnip v27.0.0-R3, Android 14, 2026-12-18; see `readiness.tsv`): the first-launch pages are passed, the game loads into the field and plays its cutscenes with video, subtitles and sound, at the engine's 60 fps interval. The offline HTML page has no web view on Android: for the 32-bit guest it is answered synthetically (`hle_offline.c`: exit reason 3 and a last URL whose tail after 21 bytes is a number; `DM_OFFLINE_PAGE_REASON` / `DM_OFFLINE_PAGE_NUMBER` probe the answer, and `0` gets past the page). The opening movies play with H.264 through the phone's MediaCodec decoder (`plat/movie_avc_android.c`).

Upstream on an Apple M4 Pro played the opening movies and the title sequence at 1280×720 and 60.0 fps, and New Game on Normal reached Motorville, standing outside the shop at a measured 60.0 fps over two 300-frame windows with no red diagnostics; the stock baseline there was 30.0 fps. Combat, later scenes and iOS were not validated upstream (final iOS packages skipped). The host applies the translator's `FPS_CUT_MODE` timing byte at start (`loader.c` `dm_fps_state_apply`, from `fps_target`; `DM_FPS_TARGET` overrides it, 0 or 30 keeps the game's own timing), so the engine runs at its 60 fps interval; these modules have no frame-step state page, and the game keeps its own present interval (`hle_nvn.c` `fps_present_cap`). The in-game panel (or `DM_CTL` `fps <n>`) switches 60 / 30 live (`loader.c` `dm_fps_cut_set`).

## Shaders

The bulk of the shaders live in VFS3 archives in `data.vfs` as PACK assets (a length prefix and a zstd 0.4 frame): the two graphics packs hold 394 and 2,922 GLSLC records, 2,163 unique shaders with the four loose ones in RomFS `shaders/` (`fs_missing.ps`, `fs_texanime.ps`, `vs_missing.vs`, `vs_texanime.vs`). `dm/gfx/tools/vfs3.py` reads those archives for `shader_split.py` (`shader_groups /=root`: everything is the root group); the Android library is built from the split by `vk_android_build.py` like other NVN titles ([Android shader pipeline](../../../android/SHADERS.md#versions)). The split needs a zstd with legacy (v0.4) frame support.

## Frame rate

`fps_target 60` in `game.tsv` names the target; the translator finds the engine's frame-interval load (upstream matched it once at main+0xb52b18 on 1.0.2 and main+0xa20790 on 1.0.0, and exercised both translated selectors on Apple silicon for all 65,536 halfword values: only interval 2 changes, and only when enabled) and emits `FPS_CUT_MODE`. Use `DM_FPS_TARGET=30` for the original timing, including the 60 fps title sequence. Leave `present_interval` at `game`: upstream found forcing display pacing alone doubled the speed of the fade into Motorville (a comparable part took 12 frames at stock 30 fps, 12 with display pacing alone and 24 with the engine at 60 fps).

## Found on this game

- ARM32 vector bit tests at main+0xb512e8 during startup; the title and opening scenes also use VPMIN.F32, VMOV.16 and VRINTM.F32.
- ARM and Thumb interworking: 117 BLX sites call the Thumb function at main+0x15e82c; the translator found 3,032 Thumb instructions, including nine table branches.
- VFS3 archives with PACK assets in `data.vfs` (see [Shaders](#shaders)).
- The first-launch licence and privacy pages are offline pages whose footer buttons enable A only after scrolling to the bottom (B declines); upstream needed synchronous page handling on ARM32 and a movie-callback mutex ownership fix for the opening movies. On Android there is no web view: the page is answered synthetically for the 32-bit guest (see [Android status](#android-status)).
- The offline page's answer is parsed: the game takes only exit reason 3, then reads `atoi(GetLastUrl() + 21)` (main+0x7fd920 / main+0xbed528; `"...pp.htdocs/index.html?"` is exactly 21 bytes and is in `main`).
- Movie client events: `DecoderEvents` holds 4-byte guest pointers on ARM32, but `RegisterClientEvents` read them as 8-byte ones, so every entry was rejected and `d->ev[]` (the SDK's fallback for an entry that is no longer an event) stayed empty: the input-available event after `Start` went nowhere, the decoder never got a packet, and the loading screen after the offline page spun forever.
- Host helper threads (`dm_guest_thread_spawn`) on ARM32 are plain pthreads: without `arm32_thread_init` a call into guest code from one (the movie player signalling its events) died in `arm32_call`.
- A movie frame written into a texture the GPU had already used was dropped: a whole-level CPU write now takes the image back from the GPU (`mtl_tex_cpu_over`), otherwise the picture never reached Vulkan and the cutscene was black with subtitles and sound only.
- `DM_THR_DUMP=<seconds>` dumps every guest thread's state periodically (at most 5 times): the loading stall kept presenting frames, so the watchdog's stall dump never fired.

## Open

- Combat and later scenes are unvalidated (upstream played only the opening to Motorville; the Android runs reached gameplay and cutscenes, 2026-12-18).
- Only the Turnip driver is measured (v27.0.0-R3); the stock Adreno driver is untested.
- iOS embedding of translated modules is not ported (the loader refuses them there with a clear message). Prepare on the phone works: the in-process packer calls the translator as a library (`libarm32_xlate.so`, `arm32_xlate_nso`) and assembles the Thumb records in Python (`arm32_asm.py`), so no PC and no clang are needed.
- Host-side direct calls to the guest's `DestroySystemEvent` (audren, the movie codec) are still 64-bit-shaped here; upstream routes its wrapper through `arm32_call`. The movies play on device despite it.
