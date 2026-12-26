# Troublemaker (`01001040220E8000`)

Base game 1.0.2 (`v65536`, the `.nup` meta block: Troublemaker, SOFT SOURCE PTE LTD; the project's own name is
"Troublemaker: Raise Your Gang", PT Gamecom Team Studio), SDK 17.5.6. Unreal Engine 4.27.2
(`SDK MW+EpicGames+UnrealEngine-4_27_2` in `main`), NVN, `subsdk0` = `NintendoSDK_movie`. Modules `main`,
`subsdk0` and `sdk`.

Status: surveyed from the game's `.nup` (read in place, no extraction) and split for its shaders. Tested on
Android (2026-12-24): runs smoothly at 30 fps with the Turnip Vulkan driver (first device run, by the user).
No Mac host run is recorded. The memory layout is carried over from Stray (same Unreal/SDK builds), not
measured for this game.

## What it needs

| Setting | Where | Why |
|---|---|---|
| `mem_reserve 0x140000000`, `mem_alias 0x118000000`, `mem_stack 0x10000000`, `app_pool 0xCD500000` | `game.tsv` | Unreal's `nninitStartup` reserves a 62 GB engine region; the rewriter's engine-wide rules cut the `FMallocBinned3` constructor and give the region what the alias region has room for. Layout carried over from Stray ([010075101EF84000](../010075101EF84000/README.md#what-it-needs), the same Unreal Engine 4.27.2 / SDK 17.5.6 builds and the same `sdk`/`subsdk0` build IDs); not measured here — the heap check sizes the heap region at bring-up |
| `sys_resource 0x4000000` | `game.tsv` | the NPDM declares 64 MB of system resource |
| `fps_target 60` | `game.tsv`, `hle_fpslock.c` | the shared Unreal timing code: the host writes 1 into `rhi.SyncInterval`, so the game asks for present interval 1 itself instead of the Switch's 2. The first phone run (2026-12-24, Turnip) held 30 fps; whether 60 is device-bound there or the limiter did not engage is not yet separated |
| `pad_layout full` | `game.tsv` | the pak's `DefaultInput.ini` maps `Gamepad_RightX`/`Gamepad_RightY`: a 3D game with a free camera on the right stick. Unverified here |
| `shader_groups ShaderArchive-Global-=global ShaderArchive-=game` | `game.tsv` | the two shader code archives: the engine's global shaders and the game's material shaders |

No `depth_mode` is set: set it to `zero` only if a run or disassembly shows the game selecting near = 0
(Stray sets it from its boot observation; nothing measured for this game yet). No game-specific host hook or rewriter
cut is included at this stage: the build registered here is 1.0.2 (`v65536`), and any build-bound patch must
wait for a run that shows what it fixes.

## Files and shaders

- One `.nup` package, base only: `exefs/` (`main`, `main.npdm`, `rtld`, `sdk`, `subsdk0`) and a RomFS of 111
  files (2,226,076,991 bytes): the one pak `Troublemaker1_Switch/Content/Paks/Troublemaker1_Switch-Switch.pak`
  (1,170,870,651 bytes, version 11, 35,824 entries), 103 `.mp4` movies under `Content/Movies/` (the chapter
  cutscenes, 1,049,764,689 bytes), `Engine/Content/SlateDebug/Fonts/LastResort.ttf` and the `UE4CommandLine.txt`
  / manifest texts at the root. The pak's `DefaultGame.ini` has `bShareMaterialShaderCode=True` and
  `PakFileCompressionMethod=Kraken` (Oodle); there is no IoStore pair.
- The shader code archives in the pak were decoded here from the RomFS with the ooz worker
  (`dm/third_party/ooz/build.sh`, `DM_OODLE_OOZ` + `DM_UE_DECODE`; the Oodle blocks are not the game's own
  decoder): `ShaderArchive-Global-SF_GLSL_SWITCH.ushaderbytecode` (1,559 shaders) and
  `ShaderArchive-Troublemaker1_Switch-SF_GLSL_SWITCH.ushaderbytecode` (6,195 shaders), each shader an LZ4
  block (`uepak.py` `lz4_shaders`). The split found 7,533 unique shaders with no `[RED]` lines: 1,649 vertex,
  4,928 pixel, 31 geometry and 925 compute; 5,978 from the game archive and 1,555 from the global one, none
  in `main` or a loose RomFS file. It makes 925 compute answers and 1,649 variation pairs (the 1,649 vertex
  shaders are single-stage, paired with a cover of one pixel shader); `pso_pairs.tsv` is empty. Unreal
  combines vertex and pixel shaders per draw from its pipeline state, so every vertex shader is made to link
  with any pixel shader (`shader_split.py` `separable_pairs`). The tables came from the `.nup` read in place;
  no game file was copied into the repository (the decoded archives and shader package are in the work folder
  beside the survey in `/tmp`, outside the repository).

## Status

Profile, shader tables, docs and the Android game list are in place; the docs / Android game-list checks
pass. First device run (2026-12-24, by the user): the game runs smoothly at 30 fps on Android with the
Turnip Vulkan driver. `status` stays `bring-up` until a run records how far it gets (title, gameplay, save),
the system driver, and the heap request behind the survey memory rows (the
[03-bringup](../../../docs/agents/03-bringup.md) loop on the 8 GB / Adreno 650 target).

## Open

- No Mac host run is recorded. The phone run (2026-12-24, Turnip, 30 fps) confirms the boot and a smooth
  frame rate on that driver; the memory layout, the pad layout, visuals in play, the system driver and how
  far the run reached (gameplay, save) are not yet recorded.
- `pso_manifest.tsv`, `bf_want.tsv` and a `vk_prewarm.bin` are not made yet (they come from Mac or phone runs
  recorded here; the 2026-12-24 phone run's library was not measured into the repo).
- On-device shader prep (`scripts/test_ondevice_shaders.py`) is checked against a built Android shader
  library; the audit passes against this profile, but no library built from the phone run is recorded here.
