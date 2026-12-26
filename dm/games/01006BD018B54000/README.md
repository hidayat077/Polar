# The Plucky Squire (`01006BD018B54000`)

Base game 1.0.8 (`v0`), Devolver Digital, SDK 16.2.6. Unreal Engine 4.27.2 (`SDK MW+EpicGames+UnrealEngine-4_27_2`
in `main`), NVN, `subsdk0` = `NintendoSDK_movie`. Modules `main`, `subsdk0` and `sdk`.

Status: surveyed from the game's `.nup` (read in place, no extraction) and split for its shaders; not run on the
Mac host or on a phone yet. The memory layout is carried over from the other Unreal profiles on this SDK build,
not measured for this game.

## What it needs

| Setting | Where | Why |
|---|---|---|
| `mem_reserve 0xF0000000`, `mem_alias 0xC8000000`, `mem_stack 0x10000000`, `app_pool 0xCD500000` | `game.tsv` | Unreal's `nninitStartup` reserves a 62 GB engine region; the rewriter's engine-wide rules cut the `FMallocBinned3` constructor and give the region what the alias region has room for. The layout is DRAGON QUEST III HD-2D Remake's ([01003E601E324000](../01003E601E324000/README.md#memory)), on the same `sdk` build `a5cb2175…`; not measured here |
| `sys_resource 0x5000000` | `game.tsv` | the NPDM declares 80 MB of system resource |
| `fps_target 60` | `game.tsv`, `hle_fpslock.c` | the shared Unreal timing code: the host writes 1 into `rhi.SyncInterval`, so the game asks for present interval 1 instead of the Switch's 2. Unverified here |
| `pad_layout full` | `game.tsv` | a 3D game with a free camera on the right stick. Unverified here |
| `shader_groups ShaderArchive-Global-=global ShaderArchive-=game` | `game.tsv` | the two shader code archives: the engine's global shaders and the game's material shaders |

## Files and shaders

- One `.nup` package, base only: `exefs/` (`main`, `main.npdm`, `rtld`, `sdk`, `subsdk0`) and `romfs/`, whose
  `Storybook/Content/Paks/` holds `Storybook-Switch.pak` (191 MB), the IoStore pair `Storybook-Switch.ucas`
  (9.7 GB) + `Storybook-Switch.utoc`, and `global.ucas` + `global.utoc`.
- The shader code archives were decoded here from the RomFS with the ooz worker
  (`dm/third_party/ooz/build.sh`, `DM_OODLE_OOZ` + `DM_UE_DECODE`; the Oodle blocks are not the game's own decoder):
  `ShaderArchive-Global-SF_GLSL_SWITCH.ushaderbytecode` (1,563 shaders) and
  `ShaderArchive-Storybook-SF_GLSL_SWITCH.ushaderbytecode` (13,746 shaders), each shader an LZ4 block (`uepak.py`
  `lz4_shaders`). The split found 15,262 unique shaders: 2,278 vertex, 11,777 pixel, 1,147 compute and 60 geometry;
  13,703 game and 1,559 global.
- Unreal combines vertex and pixel shaders per draw from its pipeline state, so every vertex shader is made to link
  with any pixel shader (`shader_split.py` `separable_pairs`).

## Open

- No Mac host run and no phone run: the boot, the memory layout, the frame rate and the pad layout are unverified.
- `pso_manifest.tsv`, `bf_want.tsv` and a `vk_prewarm.bin` are not made yet (they come from Mac or phone runs).
