# The Invincible (`01001C70249B8000`)

The base game, 1.0.0 (`v0`), SDK 22.2.4 (`NintendoSdk_nnSdk-22_2_4-Release`, `spec: NX`). Starward Industries' first-person adventure on Unreal Engine 4.27.2 (`SDK MW+EpicGames+UnrealEngine-4_27_2`, project `TheInvincible`) with IoStore containers, NVN, PhysX 3.4, FMOD, Oodle, and `NintendoSDK_movie` (`subsdk0`).

Status: **bring-up open** — profile registered from the `.nup` read in place (`game.tsv`, `readiness.tsv`, shader tables). No Mac or Android run has been made yet; no Android shader library has been built or measured.

## Profile

No `patches.py` and no title-specific rewriter cuts.

| Setting | Where | Why |
|---|---|---|
| `build v0 1.0.0` | [`game.tsv`](game.tsv) | base package only (NACP and `.nup` meta TLV `0x0004` read `1.0.0`) |
| `modules main subsdk0 sdk` | `game.tsv` | `subsdk0` is `NintendoSDK_movie-22_2_4` |
| `romfs_marker TheInvincible/Content/Paks/pakchunk0-Switch.ucas` | `game.tsv` | IoStore container present in the base package |
| `zip_store .avi:.bank:.mp4:.pak:.ttf:.txt:.ucas:.utoc:.metallib` | `game.tsv` | pre-compressed containers, FMOD banks, and movies |
| `fps_target 60` | `game.tsv` | `Engine/Platforms/Switch/Config/BaseSwitchDeviceProfiles.ini` sets `rhi.SyncInterval=2` (30 Hz); `rhi.SyncInterval` and `t.MaxFPS` are present in `main` (UTF-16LE). Unverified on device |
| `mem_reserve 0xF0000000`, `mem_alias 0xC8000000`, `mem_stack 0x10000000`, `app_pool 0xCD500000` | `game.tsv` | carried over from the shared UE4.27 layout (e.g. [Mario & Luigi: Brothership](../01006D0017F7A000/README.md)); not measured yet for this game |
| `sys_resource 0x1800000` | `game.tsv` | `main.npdm` declares 24 MB of system resource |
| `pad_layout full` | `game.tsv` | `DefaultInput.ini` binds left and right sticks |
| `shader_groups GlobalShaderCache=global #Engine/=engine #TheInvincible/=game` | `game.tsv` | global shader cache, engine materials, and game materials |

## Files and shaders

- **RomFS:** 71 files, `6,513,678,057` bytes (6.51 GB) inside the base package (uncompressed `.nup`).
- **Containers:** `TheInvincible/Content/Paks/` holds `global.ucas` / `.utoc` and `pakchunk0..11-Switch.pak` / `.ucas` / `.utoc` (IoStore TOC version 3, unencrypted, Zlib 64 KB blocks; `pakchunk0-Switch.pak` holds 2,656 files including configs and `Engine/GlobalShaderCache-SF_GLSL_SWITCH.bin`).
- **Audio / movies:** FMOD `.bank` files under `TheInvincible/Content/FMOD/Switch/`, `.mp4` / `.avi` under `TheInvincible/Content/Movies/`.
- **Inline shaders:** `DefaultGame.ini` sets `bShareMaterialShaderCode=False`, so each material's shaders live inline in the IoStore export bundles and the global shaders live in `Engine/GlobalShaderCache-SF_GLSL_SWITCH.bin` (`shader_split.py` `ue_legacy_jobs` / `ue_inline_shaders`).
- **Split result** (read in place from the `.nup`, `J=2`, `130.4 s`, 0 `[RED]` lines):
  - **16,257 unique shaders**: 3,121 vertex, 11,863 pixel, 1,235 compute, 38 geometry
  - Sources: 13,617 game, 1,882 global, 758 engine
  - [`shader_pairs.tsv`](shader_pairs.tsv): 3,121 variation pairs (paired with cover pixel shader `1a449f90aff7f220`)
  - [`shader_facts.tsv`](shader_facts.tsv): 1,235 compute shader answer rows
  - [`pso_pairs.tsv`](pso_pairs.tsv): generated alongside the map

## Open

- First boot and gameplay testing on Android (or Mac): verify the carried-over memory layout, `depth_mode` (not yet set/confirmed), `fps_target 60`, audio (FMOD), and movies.
- Check SDK 22.2.4 compatibility during bring-up (e.g. `sdk_patches.py` node-area cut and SDK 22 runtime paths such as `ThreadLocalRegion+0x110`, `clock_gettime`, and `OpenAudioOut` noted on [Well Dweller](../0100217023F6C000/README.md)).
- Note that this dump's `control.nacp` title slot 0 reads `'x'` (publisher empty), while `DefaultGame.ini` reports `ProjectName=The Invincible` and `CompanyName=Starward Industries`, and both `control.nacp` and `.nup` meta TLV `0x0004` read `1.0.0`.
- Build an Android shader library and record `library_caps.py` / memory rows in [`readiness.tsv`](readiness.tsv).
