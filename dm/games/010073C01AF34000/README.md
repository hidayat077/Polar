# LEGO Horizon Adventures (`010073C01AF34000`)

Base package `v262144` (display version `1.4.0` by its `.nup` meta block, publisher `PlayStation Publishing LLC`), Nintendo SDK 16.2.0, Guerrilla / Studio Gobo's Unreal Engine 5 (`Glow`, IoStore, Oodle, Wwise, Bink 2), NVN. Modules `main`, `subsdk0` (`NintendoSDK_movie`), and `sdk`. Build IDs match upstream nxnative `010073C01AF34000` (`1.4.0` / `v262144`).

Status: **bring-up open** — profile registered from the `.nup` read in place (`game.tsv`, `readiness.tsv`, shader tables, `shader_files.tsv`). No Android run has been made yet; no Android shader library has been built or measured.

## Profile

No `patches.py` and no title-specific rewriter cuts. Shared Unreal structural hooks (`ue_cvar`, `ue_fixed_rate`, `FMallocBinned3`, Unreal engine region) apply automatically on `main`.

| Setting | Where | Why |
|---|---|---|
| `build v262144 1.4.0` | [`game.tsv`](game.tsv) | single package `base` at `v262144`; `.nup` meta version reads `1.4.0`. Build IDs match upstream 1.4.0 (`main=c6f56735…`, `subsdk0=ff0149d0…`, `sdk=3053b229…`) |
| `modules main subsdk0 sdk` | `game.tsv` | every module `main` imports from (`polar-tool profile-guess`); `subsdk0` is `NintendoSDK_movie` |
| `romfs_marker Glow/Content/Paks/Glow-Switch.pak` | `game.tsv` | main pak archive in the 19-file RomFS |
| `zip_store .bk2:.pak:.ttf:.ucas:.utoc:.metallib` | `game.tsv` | uncompressed archive and media extensions |
| `mem_reserve 0x140000000`, `mem_alias 0x118000000`, `mem_stack 0x10000000`, `app_pool 0xCD500000`, `sys_resource 0x1400000` | `game.tsv` | `main.npdm` declares 20 MiB of system resource (virtual address memory) and `main` never sets a heap; 5 GiB block with 4.375 GiB alias region where the shared Unreal engine-region gate fits the 62 GiB region and `FMallocBinned3` runs on a host malloc zone |
| `depth_mode zero` | `game.tsv` | `nvnDeviceSetDepthMode(NVN_DEPTH_MODE_NEAR_IS_ZERO)` at boot (verified upstream on this exact build ID) |
| `fps_target 60` | `game.tsv` | Switch defaults to 30 fps (`rhi.SyncInterval=2`); upstream verified `rhi.SyncInterval` 2 → 1 and Unreal frame-rate controls run cleanly at 60 fps |
| `pad_layout full` | `game.tsv` | 3D action-adventure game using both sticks, shoulders, and face buttons |
| `shader_groups ShaderArchive-Global-=global ShaderArchive-=game` | `game.tsv` | decoded IoStore shader code archives |

## Files and shaders

- **RomFS:** 19 files (`Glow/Content/Paks/` holds `Glow-Switch.pak`, `Glow-Switch.ucas`/`.utoc`, `Glow-Switch_0_P.pak`/`.ucas`/`.utoc`, and `global.ucas`/`.utoc`, plus Bink 2 `.bk2` movies).
- **Split result** (read in place from the `.nup`, `polar-tool shader-split`, `J=2`, `DM_OODLE_OOZ` via `dm/third_party/ooz/build.sh` `unoodle`, `DM_UE_DECODE`, `DM_SPLIT_FILES`, **`9.4 s`**, Peak RSS `795 MB`, 0 `[RED]` lines):
  - Decoded 2 IoStore archives in `5.9 s`: `ShaderArchive-IoStore-4c99307ae54af526.ushaderbytecode` (`1,257` shaders) and `ShaderArchive-IoStore-5e56c12a7415a0b6.ushaderbytecode` (`19,632` shaders) — `20,889` total
  - **20,880 unique shaders**: `1,828` vertex, `18,684` pixel, `368` compute (exact match to upstream nxnative counts)
  - Sources: `20,880` in `game`
  - [`shader_pairs.tsv`](shader_pairs.tsv): `1,828` variation pairs (paired with cover pixel shader `12c1790ef7531147`)
  - [`shader_facts.tsv`](shader_facts.tsv): `368` compute shader answer rows
  - [`pso_pairs.tsv`](pso_pairs.tsv): generated alongside the map (no supplemental pairs)
  - [`shader_files.tsv`](shader_files.tsv): written by `DM_SPLIT_FILES`

## Open

- First Android Prepare and gameplay testing on SD870 (8 GB RAM, Turnip driver): verify memory footprint, Bink 2 movies, Wwise audio, 3D prologue rendering, and `fps_target 60` pacing (30 fps fallback via `DM_FPS_TARGET=0` if GPU-bound).
- Build an Android shader library (`polar-tool vk-build`), audit with `polar-tool test-ondevice-shaders`, and record `library-caps` / memory rows in [`readiness.tsv`](readiness.tsv).
- On-device Prepare uses `OodleService` (`OodleNeed.java` matches `.pak`) to decode the IoStore shader archives via the game's own Oodle decoder.
