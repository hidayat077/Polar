# Rayman Legends: Definitive Edition (`01005FF002E2A000`)

Base game with update 1.2, SDK 1.3.1, the oldest SDK in the games table. Ubisoft's UbiArt Framework on NVN, with Pia 5.2.10 for its network play. Modules `main`, `subsdk0` (the SDK's NVN), `subsdk1` (`nn::sf`), `subsdk2` (libcurl), `subsdk3` (the SDK's movie library) and `sdk`. The profile is the NSP script's provisional one, unchanged apart from its names. The game needed four general changes, all for its SDK or its engine: the [audio renderer service](#audio), the host's [SDK 1 audio pass-through](#audio), the [Opus decoder's members](#audio) and its [shader archive](#files-and-shaders).

On the Mac (2026-11-15, M4 Pro, macOS 27.2.1), from a fresh save, with the host serving `audren:u`: the title, New game, the intro movie, the prologue and the first level, running and jumping, with music and sound effects; about 5 minutes, 0 audio underruns, 59.8 fps, no `[RED]` line but the one under [Rendering](#rendering). Earlier (2026-11-06, M1, 16 GB, macOS 26.7, the PR's own renderer), from a fresh save: the Ubisoft logo movie, the leaderboard country, the title, New game, the intro movie, the in-engine prologue and first control in the first level, running and jumping, with music and sound effects; a 5-minute run with no crash, no missing shader and one `[RED]` line ([Rendering](#rendering)). An earlier build of the same changes also reached the Main Gallery and the first world's gallery ("Teensies in Trouble"). The title runs at 54 to 58 fps, the first level at 42 to 45 (GPU 10 to 30 ms a frame at 1080p: the M1's GPU is the limit; CPU about 25% of one core); the footprint is 1.5 to 1.9 GB. The IPA was not built here; [a report on this change](https://github.com/seedds/nxnative/pull/1540#issuecomment-6696939812) has the game at 60 fps on an iPhone 17 Pro Max ([iPhone](#iphone)).

On Android (2027-01-01, realme RMX3371, Snapdragon 870 / Adreno 650, 7.3 GiB RAM, Android 14, build `9828c220`): boots and runs at about 60 fps with working audio and no crash ([Verified Android run](#verified-android-run)).

## What it needs

| Setting | Where | Why |
|---|---|---|
| 3.25 GB layout: `mem_reserve 0x100000000`, `mem_alias 0x10000000`, `mem_stack 0x10000000`, `app_pool 0xCD500000` | [`game.tsv`](game.tsv) | the provisional layout, which holds: `main` sets a heap of at most the pool − 64 MB (3.14 GB) |
| `sys_resource 0x0` | `game.tsv` | the NPDM declares 0 MB of system resource: `IsVirtualAddressMemoryEnabled` is false, as on Horizon |
| `modules main subsdk0 subsdk1 subsdk2 subsdk3 sdk` | `game.tsv` | every module `main` imports from; `subsdk3`'s movie library plays the intro and the attract movies (`video/*.mp4`) |
| `shader_groups /video/=video /enginedata/=enginedata` | `game.tsv` | the shader split's groups; every shader is in `bundle_nn.ipk`'s `enginedata/` |
| no `pad_layout` | `game.tsv` | a 2D platformer: the default 2D layout |

## Audio

- **Resolved: the host stopped at boot, `[RED] sf: the game connects to service audren:u itself`.** SDK 1 has no audio renderer in the process: its `nn::audio` is only the client of `audren:u`, which the host now serves ([SDK 1: the renderer is the `audren:u` service](https://github.com/seedds/nxnative/blob/main/docs/reference/audio.md#sdk-1-the-renderer-is-the-audrenu-service)). The game opens one renderer at 48 kHz, 240 samples a frame, with 2 voices, 2 mix buffers, one device sink, 8 memory pools and no effects or sub mixes, for its music and sound effects (an update's answer is 0x1c0 bytes). Each movie plays its AAC sound through an `AudioOut` of its own. The pull request's first fix rendered from the SDK's own structures at SDK 1.3.1's offsets, after the patch in [issue #960](https://github.com/seedds/nxnative/issues/960).
- **Resolved on Android: boot aborted with `FATAL audren: missing SDK symbol _ZN2nn5audio29ExecuteAudioRendererRenderingENS0_19AudioRendererHandleE`.** The host's in-process renderer hooks in `hle_audren.c` took over `GetAudioRendererWorkBufferSize` and `OpenAudioRenderer` for every 64-bit guest and rewrote the parameter to CPU / manual. SDK 1.3.1 has no in-process renderer, so that rewrite overwrote its revision word at `+0x30` with the execution mode (the log showed `audren:u: GetWorkBufferSize for revision 0x1, which the service budget does not know: 1 MB`) and started a host render thread that aborted at the missing `ExecuteAudioRendererRendering` symbol. Fixed in `9828c220`: `audren_inproc()` checks for that symbol; when it is absent, the host passes the work-buffer size, `OpenAudioRenderer` and `CloseAudioRenderer` through unchanged with the game's parameter, leaving `audren:u` to `hle_audren_sv.c`. The run then logged `audren: the SDK has no in-process renderer: OpenAudioRenderer passes through to the SDK (audren:u service)`, `audren:u: work buffer 0x1e000 for 48000 Hz, 2 voices, revision REV2` and `audren:u: OpenAudioRenderer ... revision REV2, work buffer 0x1e000`; `t_audren_work` covers the pass-through.
- **Resolved: the host stopped about 4 s in, `[RED] sf: the game connects to service hwopus itself`.** The game calls `HardwareOpusDecoder`'s members by name ([A hardware Opus class's members called directly](https://github.com/seedds/nxnative/blob/main/docs/reference/audio.md#a-hardware-opus-classs-members-called-directly)).
- **Current (Mac):** sound from the title screen on: 8,102 of the first 12,000 renderer frames carry sound (the logo movie's sound goes through its `AudioOut`), 19,681 of 36,000 to the first level, with no underrun. The service's effects that pass the dry signal (delay, reverb, biquad) and its unfollowed splitters do not concern this game, which opens none.
- **Android run (2027-01-01):** by 36,000 service frames, 18,290 carried sound (6,290 of 24,000 at 2 minutes); 60,000 AudioOut device callbacks had 0 underruns and 0.0 ms zero-padding. The run was stopped by the user, not closed by the game.

## Files and shaders

- RomFS: 17 files, 2.90 GB. Seven in the root (`bundle_nn.ipk` 2.6 GB and two smaller IPK archives, `.gf`, `.metapreload`, `.preres`, `.txt`), nine movies in `video/` (0.27 GB), one localisation file in `enginedata/localisation/`.
- **Resolved: a black screen after boot, 27 programs `not in the shader map`.** The shaders are whole GLSLC outputs in the engine's `.fxb` effect files inside `bundle_nn.ipk` (zlib entries), where the split did not look: it found 8, all in `main` ([GLSLC outputs in UbiArt IPK archives](https://github.com/seedds/nxnative/blob/main/docs/reference/shaders.md#glslc-outputs-in-ubiart-ipk-archives)).
- **Current:** 5,893 shaders (pixel 5,276, vertex 617) from `enginedata/shaders/compiled/nx/` (`renderpct`, `afterfx`, `font`, `movie`), all translated for the Mac; on Android the library has 5,893 shaders (6,038 modules, 11.8 MB, chain `3b38de60f53b`). `enginedata/shaders_dev/` holds a development build of the same effects, which the game does not ask for, and is left out.
- **Open:** the prewarm list (`pso_manifest.tsv`) is empty.

## Rendering

- **Current:** `[RED] NVN address lookup of an unknown name: nvnDeviceWaitForError`, twice at boot: SDK 1's NVN asks for a function the host does not have, and the game runs on without it.
- **Android run (2027-01-01, build `9828c220`):** by frame 13,200, 212 graphics + 0 compute pipelines (0 failed), 119 draws and 5 render passes a frame, recording 1.99 ms a frame; on-screen p99 16.93 ms and 8 frames dropped over the run.
- **Open:** the frame rate on the M1 ([On the Mac](#on-the-mac)): GPU time per pass has not been looked at. An M4 Pro runs the first level at 59.8 fps (frame time p95 17.1 ms), and an iPhone 17 Pro Max at 60 fps ([iPhone](#iphone)).

## Input

- B jumps; jumping into a painting of a gallery enters its world or level. A confirms in the menus and wakes the heroes at the end of the prologue.
- **Open:** with the earlier build, skipping the intro movie (Plus, then A) once left a grey screen that took no input; letting it play to the end, or choosing Continue on the title, always worked.

## On the Mac

- After the NSP script's `--platform mac` build, its printed command runs the game. The game pauses when its window loses focus, as it does on the Switch when it goes to the background: `DM_FOCUS_KEEP=1` keeps it running for a host started from a background shell, and `DM_WINDOW_TOP=1` keeps a covered window from slowing it (the title ran at about 48 fps covered).
- `DM_SAVE` must be on an APFS volume (the host says so in a red line otherwise).
- From a fresh save: A on the title, A for the leaderboard country, A on New game; the intro movie (about a minute) and the prologue play by themselves, then A wakes the heroes and the first level starts.

## iPhone

- Plays at 60 fps with the touch screen working, on an iPhone 17 Pro Max ([a report on this change](https://github.com/seedds/nxnative/pull/1540#issuecomment-6696939812), 2026-11-06, with three screenshots). The report does not give the iOS version, the console mode or how far the game was played. The IPA was not built or run here.

## Verified Android run

- **Device:** realme RMX3371 (Snapdragon 870 / Adreno 650, 7.3 GiB RAM, Android 14 / SDK 34). App `dev.nxnative.android.exp`, `Polar test · experimental/rust@9828c22`, host commit `9828c2204f2a`, profile `01005FF002E2A000`, shader chain `3b38de60f53b`. Log: `01005FF002E2A000-20270101-205923.log`.
- **Driver:** TurnipZ v0.6.0 ZSR (`libvulkan_freedreno.so`, Mesa 27.0.0-devel `git-791eb07243`, Vulkan 1.3.368, driver version `0x6863063`, driver ID 18), with `VK_KHR_pipeline_library` and `VK_KHR_map_memory2` enabled: `placed maps yes`, `graphics pipeline libraries: on`. Boot precompile was skipped by the user after 154 of 5,893 shaders (1.1 s).
- **Audio:** `audren:u` served by `hle_audren_sv.c`: work buffer `0x1e000` for 48000 Hz, 2 voices, revision `REV2`; `OpenAudioRenderer` 48 kHz, 240 samples a frame, 2 mix buffers, 2 voices, 1 sink; `audren:u: render thread started`. The host did not take over the in-process renderer (log: `audren: the SDK has no in-process renderer: OpenAudioRenderer passes through to the SDK (audren:u service)`).
- **Rendering & performance:** up to frame 13,200, 212 graphics + 0 compute pipelines (0 failed), 119 draws / 5 render passes a frame; median 59.6 fps over 15 pace readings (min 11.9 during loading, max 62.1), frame time p50 16.67–16.93 ms and p95 17.15–19.73 ms; 13,190 on-screen frames, 8 dropped; footprint 1,416–1,657 MiB. 25 long frames, the worst 1,444.6 ms at frame 2,562 (53.44 s, a 36 MB file read), the others mostly 24–27 ms. The run reached frame 13,232 (about 3 min 40 s) and ended with `[nxlaunch] stopped by the user`; no crash.
- **Known lines:** the two `[RED] NVN address lookup of an unknown name: nvnDeviceWaitForError` at boot ([Rendering](#rendering)), `[RED] vk: ADPF session of 1/2 threads not made`, and the expected Android `mtl_* not yet on Android (NVN → Vulkan replay)` stubs.

## Found on this game

- **SDK 1's audio renderer service** in the host (`hle_audren_sv.c`, through `hle_sf.c`): [SDK 1: the renderer is the `audren:u` service](https://github.com/seedds/nxnative/blob/main/docs/reference/audio.md#sdk-1-the-renderer-is-the-audrenu-service).
- **SDK 1's audio pass-through** in the host (`hle_audren.c`, commit `9828c220`): `audren_inproc()` leaves work-buffer sizing, `OpenAudioRenderer` and `CloseAudioRenderer` to the SDK when `nn::audio::ExecuteAudioRendererRendering` is absent, so SDK 1 keeps its own parameter (revision at `+0x30`) and `hle_audren_sv.c` renders `audren:u` ([SDK 1: the renderer is the `audren:u` service](../../../docs/reference/audio.md#sdk-1-the-renderer-is-the-audrenu-service)).
- **SDK 1's `HardwareOpusDecoder` members** (`hle_codec.c`): [A hardware Opus class's members called directly](https://github.com/seedds/nxnative/blob/main/docs/reference/audio.md#a-hardware-opus-classs-members-called-directly).
- **UbiArt IPK archives** in the shader split (`shader_split.py`): [GLSLC outputs in UbiArt IPK archives](https://github.com/seedds/nxnative/blob/main/docs/reference/shaders.md#glslc-outputs-in-ubiart-ipk-archives).

## Open

- The frame rate on the M1 ([Rendering](#rendering)).
- iPhone: one report so far ([iPhone](#iphone)); its iOS version, its console mode and the later levels are not known.
- The grey screen after skipping the intro movie ([Input](#input)).
- Only the start was played: the other worlds, the four-player mode, the Murfy touch levels and the online challenges are untested.
- Android: one run of about 3 min 40 s (13,232 frames, about 60 fps, audio running) stopped by the user; longer gameplay, movies, input and saving on Android are untested. `readiness.tsv` has no library-caps or memory rows yet.
