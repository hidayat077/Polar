# Trails in the Sky 1st Chapter (`01002C9022770000`)

Packed `v458752`, display version 1.0.8 (the `.nup` meta block), SDK 21.4.4 (`NintendoSdk_nnSdk-21_4_4-Release`, `spec: NX`), NVN. Nihon Falcom's engine — the same as [Trails in the Sky 2nd Chapter](../01007A2027548000/README.md)'s, with the same `sdk` and `subsdk0` (`NintendoSDK_movie`) build IDs; only `main` differs. Published by GungHo Online Entertainment America, Inc. (`.nup` meta publisher). The container holds a single base package: ExeFS `main`, `main.npdm`, `rtld`, `sdk`, `subsdk0`, and a 90,231-file RomFS of 13.61 GiB.

Status: **bring-up** — profile registered from the `.nup` read in place (`game.tsv`, `readiness.tsv`, shader tables). Boots into title screen, opening cutscene, and gameplay on Android (`dev.nxnative.android.exp`, RMX3371 / SD870 / Adreno 650 / 7.3 GiB RAM / Turnip `v27.0.0-R3_SD870-Opt_`). First run (`exp` v632) aborted at `main+0x56a4c8` due to `mem_alias 0x118000000` starving `base_heap` (fixed by `0a42e74e`, `mem_alias 0x98000000`); multi-pool texture flickering was fixed by `94727217` (`vka_bind.c`).

## Profile

Build-ID gated `patches.py` for `1.0.8` (`main=4cabd528adbc28e8f35ec047c0abc4cd`): `DM_RENDER_SCALE` (`main+0x87cc` init/mode-change and `main+0x8620` per-frame dynamic-res override) and live `DM_TR1_NO_POSTFX` (`main+0x2e55f8..+0x2e6988`, skipping SSAO/SSR/Volumetric Fog/DoF/Glow/God Rays/Motion Blur/TAA/SMAA/FXAA while keeping ToneMap/ColorCorrect/Deferred/Outline/Sky/UI).

| Setting | Where | Why |
|---|---|---|
| `build v458752 1.0.8` | [`game.tsv`](game.tsv) | the single package is `base` at `v458752`; the `.nup` meta block's version reads `1.0.8`. Module build IDs are from offset `0x40` of each NSO |
| `modules main subsdk0 sdk` | `game.tsv` | every module `main` imports from (`profile-guess` on the extracted ExeFS); `subsdk0` is `NintendoSDK_movie` |
| `romfs_marker movie_en/mp4/sora_1st_ed.mp4` | `game.tsv` | the 1st Chapter's ending movie, present in this RomFS (cf. `sora_2nd_ed.mp4` in the 2nd Chapter's profile) |
| `zip_store .bmp:.mp4:.otf:.png:.metallib` | `game.tsv` | carried over from the 2nd Chapter's profile (same engine and asset layout) |
| `mem_reserve 0x140000000`, `mem_alias 0x98000000`, `mem_stack 0x10000000`, `app_pool 0xCD500000`, `sys_resource 0x1000000` | `game.tsv` | `main+0x56a440` asks `SetMemoryHeapSize` for `((total - used) & ~0x1fffff) - 0x48200000` (`<= 0x85200000` / 2.08 GiB for `app_pool = 0xCD500000`). The earlier `mem_alias 0x118000000` left `base_heap` at 128 MiB and aborted at `main+0x56a4c8` on Android (RMX3371, `exp` v632). Lowered to `0x98000000` (matching the 2nd Chapter) for a `0x88000000` (2.125 GiB) heap region |
| `depth_mode zero` | `game.tsv` | confirmed on this build (`[nvn] depth mode near=0 (as D3D / Metal)`) |
| `fps_target 60`, `present_interval display` | `game.tsv` | the engine sets `mgr+0x2c` / `gfx->set_target_fps` (`main+0x551200`, vtable `+0xd8`) to 60, 30 (`main+0x484c54`), and 20 (`main+0x8914`, `main+0x255744`) and advances at variable frame rate; display pacing enables live Frame rate cap choices (including 30 and 60 fps) in Game settings and the Side Panel alongside `TR1_PATCHES` (`dm_fps_state_no_fstep() == 1`); on-device verification pending |
| `shader_groups` (RomFS top-level groups) | `game.tsv` | the 2nd Chapter's groups, verified against this RomFS's top level (`asset/`, `asset_de/` … `movie_en/`, `system/` …) |

## Memory

- Verified in `main.patched.bin` (`4cabd528adbc28e8f35ec047c0abc4cd`): `main+0x56a440` subtracts `0x48200000` (1.127 GiB) from the 2 MiB-aligned available pool for `SetMemoryHeapSize` (`<= 2.08 GiB` at `app_pool = 0xCD500000`). Setting `mem_alias 0x98000000` gives `base_heap = 0x88000000` (2.125 GiB).
- `main+0x56e154` also carries the 2nd Chapter's `fmov d0, #10.0` allocator reservation (`0x2d1400000` = 11.27 GiB). On Android without `DM_ALIAS_SIZE`, `hle_svc.c` expands the alias region to a 64 GiB VA floor when the kernel allows it; on a phone-class alias region (or if the floor reserve falls back), enroll `sora_allocator_reservation` in [`dm/tools/engine_patches.py`](../../tools/engine_patches.py) via `patches.py` / `patches.toml`.

## Files and shaders

- **RomFS:** 90,231 files, 14,618,417,178 bytes (13.61 GiB) inside the single package (`.nup` verified: 90,246 files in the package, 0 bad). Top level: `asset/` (44,109 files), `voice/` and `voice_en/` (17,196 each), `se/` (3,817), `vfx/` (1,757), `scene/` (1,135), the `script_*` / `table_*` language folders, `layout/`, `system/`, `bgm1/`–`bgm3/`, and `movie_en/mp4/` (the opening, ending, and logo movies).
- **Shaders:** the same GLSLC compiler outputs as the 2nd Chapter's — `.nvn` files under `asset/nx/shader/` plus a handful in `main`.
- **Split result** (read in place from the `.nup`, `polar-tool shader-split`, `J=2`, `178.4 s`, 0 `[RED]` lines):
  - **6,602 unique shaders**: 1,271 vertex, 5,294 pixel, 37 compute
  - Sources: 6,584 in `asset/`, 18 in `main`
  - [`shader_pairs.tsv`](shader_pairs.tsv): 1,271 variation pairs (paired with cover pixel shader `8016d3f74ef566e1`)
  - [`shader_facts.tsv`](shader_facts.tsv): 37 compute shader answer rows (one asks for 45,056 bytes of threadgroup memory, past Metal's 32 KB, as in the 2nd Chapter)
  - [`pso_pairs.tsv`](pso_pairs.tsv): generated alongside the map (no supplemental pairs)

## Verified Android run

- **Device:** realme RMX3371 (Snapdragon 870 / Adreno 650, 7.3 GiB RAM, Android 14 / SDK 34), `dev.nxnative.android.exp`, Turnip. The stock SD870 system driver lacks Vulkan 1.3 (black screen), so testing requires Turnip.
- **Driver note:** `Turnip_v27.0.0-R3_SD870-Opt_` (`Mesa 27.0.0-devel-lto`, `git-4edd97cf03`) shows a 1-frame `D16` shadow-map tile flicker in `e356305a9fe7e4de` (persists under `DM_VK_SAFE_RENDER=1` and `TU_DEBUG=nolrz/noubwc/sysmem`). Switching to `Turnip_v27.0.0-R4` (`Mesa 27.0.0-devel`, `git-da3f9ea9b1`, Vulkan 1.4.370) eliminates the flicker completely.
- **Memory:** `heap 2.02 GB (heap region 2.12 GB)`, alias region expanded `2.38 GB -> 64.00 GB`, `address region 11.27 GB at alias +0.06 GB` (`main+0x56e17c`), mapped up to `+1.50 GB` (`0.34 GB` active).
- **Pools & rendering:** three live texture pools (pool #1 base `0`, pool #2 base `10240`, pool #3 base `20480`). Commit `94727217` (removing duplicate `tex_base` addition in `vka_bind.c`) stopped the multi-pool atlas swap/flickering and cleared `NULL_BINDING` (`721 -> 0`), `3D binding` fallback (`1 -> 0`), and `feedback snapshot` (`74 -> 0`).
- **Performance & audio:**
  - Native `1.00x` + PostFX ON: `26.2–27.3 fps` (GPU busy p50 `32.3–33.9 ms`, ~`600–744` draws/frame).
  - `DM_RENDER_SCALE=0.75` + PostFX ON (`Turnip_v27.0.0-R4`, `exp@c404e42`): **55.1–56.0 fps** (GPU busy p50/p90 `16.3–16.5 / 19.3–19.4 ms`, replay `11.0–11.6 ms`).
  - `DM_RENDER_SCALE=0.50` + `DM_TR1_NO_POSTFX=1` (`exp@c404e42`): **60.0 fps** locked (GPU busy p50/p90 `11.0–11.1 / 14.2–14.4 ms`, `36` RP, replay `8.4–8.7 ms`; live PostFX toggle verified mid-session).
  - `audren` 48 kHz (SDK 21 command headers), `0` underruns in the sampled window.

## Open

- Longer gameplay testing across zones, movies, and battles (note: `subsdk0` movie warning `Try to use the audio data of the movie file but there is no audio data.` appeared during the run).
- Remaining `DM_VK_AUDIT=1` entries (visuals normal on `Turnip_v27.0.0-R4`): `SYNC_RAW_SUSPECT` (`f9791dd31edcfaa1`, `tex#263` 1×1), `TBDR_DISCARD_HAZARD` (`f46313c22380f38f`, `tex#288`), `CLASS_MISMATCH` (`cd75a1890f7bada0`, `tid=10542` 1×1×1 float image slot), and `UNWRITTEN_SAMPLE` (`tex#232`). The earlier `16 ALIAS_HAZARD` hits were false positives from comparing Vulkan padded `mr.size` instead of guest `L.size` (fixed in `dc4655c9`).
- For phone-class alias regions without the 64 GiB Android floor (or iPhone), enroll `sora_allocator_reservation` from `dm/tools/engine_patches.py` via `patches.py` and `patches.toml` under `tools-rs/crates/polar-nso-rewrite/data/game_patches/`.
- Only this package (`v458752` / 1.0.8) is registered; earlier versions and any DLC are not in this dump. No smoke route yet.
- Run `dm/tools/library_caps.py` on the Android shader library and record feature/memory rows in [`readiness.tsv`](readiness.tsv).
