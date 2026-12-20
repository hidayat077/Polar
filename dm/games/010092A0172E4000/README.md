# It Takes Two (`010092A0172E4000`)

Updates 1.0.3 (v196608) and 1.0.5 (v327680) over the base game, SDK 13.3.5. Hazelight Studios, Unreal Engine 4 with AngelScript gameplay scripts (5,655 `.as` files under `Nuts/Script` in both versions), NVN, Wwise. Modules `main`, `subsdk0` (the SDK's movie module) and `sdk`. The two DLC packages (Friends Pass, Full Game) are licences with no content. Two-player only: local split-screen co-op.

Status for 1.0.3: on the Mac, the boot (the Turn Me Up logo, the title), the first-run setup (language, EA's privacy policy and user agreement, accessibility, sound, usage sharing), the main menu, Play Local with two players (both join and pick their characters), the opening cutscenes (about 6 minutes) and the first level of The Shed in split-screen play with both players moving; Continue from the save. 60 fps in play (30 on the Switch), about 3.7–4.2 GB resident and 1.3–1.9 GB of Metal allocations over 11 minutes, no `[RED]` line. Tested on 2026-11-20 with sound off (scripted player 2, engine `ccd834e0`) and on 2026-11-21 on an Apple M5 Max (macOS 27.2.1, PR #3101 head `ae6bc43`) with two physical controllers and sound on (last 300 frames: p50 16.59 ms, p95 18.83 ms, 299 shown and 2 dropped; four display-link queue drains near the opening cutscenes, open below).

Status for 1.0.5: this build (`main=c33bba0dd553dc5ccce667f61d9856c0`, package `v327680`) is registered from a user's dump read in place (`.nup` base package `v327680`, no extraction): `subsdk0` and `sdk` carry the same build IDs as 1.0.3, the SDK strings in `main` and `sdk` are 13.3.5, `main.npdm` still declares 80 MB of system resource, and the RomFS still holds `Nuts/Content/Paks/Nuts-Switch.pak` with the same 5,655 AngelScript files, so the 1.0.3 profile settings carry over unchanged. Upstream booted this build on a Mac to split-screen in The Shed on 2026-12-09 (scripted controllers, sound on, no `[RED]` line; the shared Unreal rewrite found the allocator, address-region and present-interval sites in its new `main`). On Android it is **unverified on device / CI build pending**: the game is enrolled in the experiment APK as bring-up with shader tables generated from this dump, but no Android shader library has been built from it yet (Prepare builds that on the phone), and the two-phone local-wireless test (`DM_NETWORK=lan`) is still open (see [Open](#open)).

## What it needs

| Setting | Where | Why |
|---|---|---|
| A 5 GB guest block (4.375 GB alias region): `mem_reserve 0x140000000`, `mem_alias 0x118000000`, `mem_stack 0x10000000`, `app_pool 0xCD500000` | [`game.tsv`](game.tsv) | the standard virtual-address layout ([Provisional Unreal profiles asked an iPhone for 64 GB]](../../../docs/reference/memory.md)): `nninitStartup` reserves a 62 GB engine region, and the rewriter's engine-wide rule gives it what the alias region has room for ([Unreal's engine address region and its options](../../../docs/reference/memory.md#unreals-engine-address-region-and-its-options)). The Mac reserves the Switch's 64 GB alias region regardless ([The Mac's alias region is the Switch's 64 GB]](../../../docs/reference/memory.md)); the address region check reached alias +62.06 GB in its first 15 s in `nnMain` on that 64 GB layout |
| FMallocBinned3 constructor call cut, the host's allocator in its place | the rewriter's engine-wide rule (`dm/tools/ue_malloc.py`), no build ID | [Unreal's FMallocBinned3 replaced by the host allocator](../../../docs/reference/memory.md#unreals-fmallocbinned3-replaced-by-the-host-allocator); the rewrite log: `cuts 2 obs 2` in `main` |
| `sys_resource 0x5000000` | `game.tsv` | the NPDM declares 80 MB of system resource |
| `fps_target 60` | `game.tsv`, `hle_fpslock.c` | the host writes `rhi.SyncInterval` 2 → 1; see [Frame rate](#frame-rate) |
| `depth_mode zero` | `game.tsv` | the address region check boot saw `nvnDeviceSetDepthMode` with near = 0 |

## Frame rate

- **Current:** 60 fps in play (59.3–60.0 in the power lines' windows of 300 frames, The Shed; M5 Max two-controller sound-on run on `ae6bc43`: p50 16.59 ms, p95 18.83 ms, 299 shown / 2 dropped). The game asks for present interval 2; with `fps_target 60` the host writes `rhi.SyncInterval` 1 on both threads ([Unreal's frame limit and present interval, found by name](../../../docs/reference/frame-rate.md#unreals-frame-limit-and-present-interval-found-by-name)). `bUseFixedFrameRate` is off: the rewriter found `UEngine::FixedFrameRate` (`[main+0xacf7858]+0x7a8`, the flag bit 0x40 of `+0x7a4`), but the host logged no write, so the engine steps by the time that passed.
- **Checked 2026-11-20:** the same 2 s stick hold for both players from the level's start covers the same distance at 30 and at 60 (screenshots framed alike). Not checked: jumps, timed puzzles, cutscene length at 60; 120 not measured (no `fps_max`).

## Memory

- The heap check: the C library heap is 0.01 GB, the engine region 62 GB.
- From the boot into The Shed: 3.7–4.2 GB resident, 1.3–1.9 GB of Metal allocations, flat over 11 minutes.

## Files and shaders

- One pak, `Nuts/Content/Paks/Nuts-Switch.pak` (9.9 GB, the profile's `romfs_marker`); `Nuts/Script` holds the AngelScript sources and their caches.
- Shaders: 32,102 in both versions (vertex 5,080, pixel 24,770, compute 2,171, geometry 81), all built on the Mac for 1.0.3. 119 pixel shaders lose a bindless `imageBuffer` access in translation (`[RED] lost without failing`) in that build; no shader that reaches the screen on the route above showed a fault, and no shader was missing from the map. Upstream's 1.0.5 Mac build translated all shaders with zero reported losses. The Android tables (`shader_map.tsv`, `shader_facts.tsv`, `shader_pairs.tsv`, `pso_pairs.tsv`) were generated from the 1.0.5 dump above with `shader_split.py`: 32,102 shaders with the same stage counts, no `[RED]` or unreadable-file lines. They are this version's tables (`shader_versions v327680`); a 1.0.3 dump has the same shader set on the Mac, but only a matching split is guaranteed.
- The offline pipeline archive (`pso_offline.py`) failed on the earlier `ccd834e0` bring-up (`applegpu-nt: error: cannot find private metadata at offset '8'`); that failure was fixed generally in `pso_offline.py` ([Specialized second functions in the offline pipeline archive]](../../../docs/reference/shaders.md)), though rebuilding the offline archive on current `main` is not yet verified here. `pso_manifest.tsv` is still the provisional empty list.

## Input

- Two players, split screen. Play Local's Join is the game's own lobby: a press on player 2's npad joins, no controller applet was opened. The log shows the supported npads set to `0x1ff` (No1–No8 and Handheld), then `0x7`. Each Mac controller is its own player, or the keyboard is player 1 with `DM_KBD_PLAYER=own` and the first controller player 2.
- Verified on 2026-11-21 on macOS 27.2.1 (M5 Max) with two physical controllers: both join, pick characters, and move in split screen in the opening area and The Shed's first room. The earlier bring-up drove player 2 with a local `DM_CTL` extension (`p2 <keys>`), not part of this profile.

## Mac routes

- First start: A at the title, A through the setup pages, B (disable usage sharing) → main menu. Play Local → New Game (or Continue) → player 2 presses A to join → A (Proceed) → character select: player 1 left, player 2 right, both A. The opening cutscenes end in The Shed's first room.
- Later starts skip the setup pages (the save keeps them).

## Open

- Opening-cutscene ~1-frame pauses seen on `ae6bc43` (M5 Max, sound on), where the log showed four display-link drains (`16.7 ms` extra tick each) at frames 1158/1281 and 2326/2450 (~2.05 s apart, `LINK_DRAIN_SECS = 2.0`). Re-run the same cutscenes on current `main` (which adds display-link latch/acquire, movie decoder, and audio fixes) with `DM_AUDIO=1` and `DM_AUDIO=0`, comparing movie decoder (`DM_MOVIE_TRACE=1`) and display-link logs before attributing the pauses to audio.
- Play past The Shed's first room.
- Rebuilding the offline pipeline archive on current `main` and recording `pso_manifest.tsv` (first-use pipeline hitches up to 200 ms until a prewarm list is recorded).
- iPhone and iPhone-sized alias layout (`DM_ALIAS_SIZE=0x118000000`): not tested; Mac runs used the Mac's 64 GB alias region.
- Android: the 1.0.5 build is registered in `game.tsv` from the dump above, the shader tables are generated from that dump, and the game is enrolled as bring-up (`readiness.tsv` status row, the experiment APK's `nxGames`); it is not on the stable APK's list or the player page yet. Still open: a Prepare and a boot on a phone (the phone's split, with the game's own Oodle, must reproduce these tables or Prepare asks for Try anyway), and after that the two-phone test of the game's local wireless mode with LAN play on (`DM_NETWORK=lan`, automatic discovery): unverified on device.
