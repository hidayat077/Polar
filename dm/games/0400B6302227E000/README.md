# The Adventures of Elliot: The Millennium Tales (`0400B6302227E000`)

Switch 2 update `v196608` (the `.nup` carries no display-version metadata; upstream's inbox captures report `1.0`, and the NCM version stands in [`game.tsv`](game.tsv)), Nintendo SDK 20.5.17 built for the Switch 2 (`Ounce`; `NintendoSDK_NVN-20_5_17` in `sdk`), NVN2. Square Enix's action RPG on Unreal Engine 5.6.1 (`UnrealEngine-5_6_1` and NVN2RHI paths in `main`), with CRIWARE (`CRI Base` / `Mana`). Modules `main`, `subsdk0` (NintendoSDK_movie) and `sdk`; `rtld` is replaced by the host.

Profile made from a survey of the user's own `.nup`, read in place through `dm/tools/nup.py` (TOC and file streams only; the `.nup` was not unpacked or extracted anywhere, and no `.nsp` was involved). **Mac opening and Eastern Hucarea gameplay verified in upstream nxnative** (2026-12-11, Apple M6 Mac mini: fresh save through the title screen, difficulty selection, opening movie and prologue cutscenes into live player control in Eastern Hucarea, zero `[RED]` lines); **Android bring-up is still open** — no run with this repository has been made yet.

## Identity

- Title ID / program ID `0400B6302227E000` (`main.npdm` `ACI0`, 64-bit). The `.nup`'s meta block names it `The Adventures of Elliot: The Millennium Tales`, with no version record.
- Packages: one `base` package at `v65536` (ExeFS only, no RomFS) and its update `update/196608` (`0400B6302227E800`, ExeFS and RomFS: the update carries the whole game, as a Switch 2 update package does), plus two add-on packages, `0400B6302227F001` and `0400B6302227F002`, each a RomFS holding one 14-byte `Aoemt.txt` (`AOEMT_DLC01_WW` / `AOEMT_DLC02_WW`). Only the update's build is registered in `game.tsv`: the base package has no RomFS of its own to play from. The base `main` is build `7b707dd396f2ea13d994db200bcd3228` (its `sdk` and `subsdk0` are the update's builds).
- `build v196608 v196608` keyed by NSO build ID: `main=31f9455b517fe8368243ce1d226e462a`, `subsdk0=5cc1f9acaf624d2a13b3cb69d8132d05`, `sdk=32a9ac1480a6f0e9e2e8a813ae9cd731`.
- Update `main` 67,577,528 bytes stored (123.4 MB decompressed: text, rodata and data segments, bss 27.7 MB, far), `sdk` 7,326,594 bytes, `subsdk0` 749,478 bytes; `main` imports `nvnBootstrapLoader` (759 imports).

## Memory

- The update's NPDM declares **64 MB of system resource** (`sys_resource 0x4000000`, virtual address memory on; the base package's NPDM declares 20 MB).
- Keys adopted from upstream nxnative's profile, measured there on the Mac (alias usage reached +3.75 GB during the opening and Eastern Hucarea gameplay, within the 4.375 GB alias region): `mem_reserve 0x140000000`, `mem_alias 0x118000000`, `mem_stack 0x10000000`, `app_pool 0x240000000` (the Switch 2's 9 GB pool, `spec: Ounce` in `sdk`). A 5 GB guest block (256 MB in front + 4.375 GB alias region + stack/heap regions). Unreal's `nninitStartup` reserves a 62 GB address region; the rewriter cuts the `FMallocBinned3` allocator in any Unreal 4/5 `main` (`dm/tools/ue_malloc.py`, `dm/tools/ue_region.py`). Unmeasured on Android: refine on a phone run.

## Files and shaders

- Update RomFS: 14 files, 15,399,213,532 bytes.
  - `Elliot/Content/Paks/`: `Elliot-Switch2.ucas` (11,696,601,568 bytes) and `.utoc` (28,570,830), `Elliot-Switch2.pak` (3,613,329,403) and the `global.ucas` / `global.utoc` pair (3,204,096 / 782 bytes) — Unreal Engine 5.6 IoStore containers.
  - `Manifest_UFSFiles_Switch2.txt` (51,846,690 bytes) lists the IoStore's virtual files; `UECommandLine.txt` points at `Elliot/Elliot.uproject`; `Engine/Content/Renderer/TessellationTable.bin` and the Slate debug font complete the RomFS.
- `romfs_marker Elliot/Content/Paks/Elliot-Switch2.ucas`, `zip_store .pak:.ttf:.txt:.ucas:.utoc:.metallib`.
- Shaders: the IoStore shader libraries hold 97,357 game shaders and 4,577 global shaders (`ShaderArchive-Elliot-SF_GLSL_SWITCH2-SP_GLSL_SWITCH2`, `ShaderArchive-Global-SF_GLSL_SWITCH2-SP_GLSL_SWITCH2`). `shader_split.py` read the `.nup` in place (`DM_UE_DECODE` with the `ooz` worker; the decoded archives and the shader package are beside the `.nup` in `0400B6302227E000-work/`) and found **51,501 unique** in [`shader_map.tsv`](shader_map.tsv): 8,875 vertex, 35,662 pixel, 6,960 compute and 4 geometry (47,133 from the game archive, 4,368 from the global one), with 8,875 variation pairs in [`shader_pairs.tsv`](shader_pairs.tsv), 6,960 compute answers in [`shader_facts.tsv`](shader_facts.tsv), and an empty [`pso_pairs.tsv`](pso_pairs.tsv). The shaders are expected in the UE shader code archives, not loose in the RomFS: the split skipped the `.pak` / `.utoc` / `.ucas` containers themselves. Upstream translated and compiled all 51,501 for the Mac with no failures; no Android shader library has been built here yet.
- The add-ons were not split: a program 0 profile's tables are the base game's (`pack_android.py` splits add-ons only for a program `n > 0`). Whether the DLC needs shaders of its own is open.

## What it needs

| Setting | Where | Why |
|---|---|---|
| `pad_layout full` | [`game.tsv`](game.tsv) | a 3D action RPG: both sticks in use |
| 5 GB guest layout with the 9 GB Ounce pool: `mem_reserve 0x140000000`, `mem_alias 0x118000000`, `mem_stack 0x10000000`, `app_pool 0x240000000`, `sys_resource 0x4000000` | `game.tsv` | upstream's measured layout (alias reached +3.75 GB on the Mac); unmeasured on Android yet |
| `depth_mode zero` | `game.tsv` | the game selects near-zero depth through `nvnDeviceSetDepthMode` at boot (measured upstream on the Mac), so offline pipeline bases use `main0_z` |

Not set yet (Android bring-up's to find): the frame-rate keys — upstream measured native 60 fps (present interval 1, no frame-rate patch) on the Mac; Android pacing is unmeasured.

## Open

- Android bring-up: no boot run with this repository has been made (upstream's Mac loop verified the opening and Eastern Hucarea gameplay). The adopted memory layout is unmeasured on Android — resident memory on the Mac settled around 6.1–6.4 GB upstream, so a phone run (system driver and Turnip) must measure it within the device's RAM.
- Whether the add-ons (`0400B6302227F001` / `0400B6302227F002`) need shaders of its own in the tables.
- No Android shader library has been built, so [`readiness.tsv`](readiness.tsv) carries only the `status` row; add its feature/memory rows from a measured Prepare (`dm/tools/library_caps.py`).
- The prewarm list is empty until recorded from runs.
- iPhone: untested; no IPA has been built.

## Found on this game

No recorded findings yet.
