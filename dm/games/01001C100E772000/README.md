# LEGO Jurassic World (`01001C100E772000`)

Base package `v65536` (display version `1.0.1` by its `.nup` meta block, publisher `WBIE`), Nintendo SDK 7.3.2 (`NintendoSdk_nnSdk-7_3_2-Release`, `NVN-7_3_2`, `libz-7_3_2`), Traveller's Tales' engine, NVN. The container holds a single base package: ExeFS `main`, `main.npdm`, `rtld`, `sdk`, `subsdk0` (`GLSLC`), `subsdk1` (`NintendoSDK_movie`), and six legacy TT Games `.DAT` v-7 archives (`GAME.DAT`, `GAME0.DAT`, `GAME1.DAT`, `DLC1.DAT`–`DLC3.DAT`).

Status: **bring-up** — profile registered from the `.nup` read in place (`game.tsv`, `readiness.tsv`, shader tables, `shader_files.tsv`). Boots and plays cleanly with working audio on Android (`dev.nxnative.android.exp@b75baa3`, RMX3371 / SD870 / Adreno 650 / 7.3 GiB RAM / Turnip `v27.0.0-R3_SD870-Opt_`). An initial audio bug (full-scale noise from `I3dl2ReverbEffect` colliding with default `DeviceSink` ID `0x13` in SDK 7.3.2) was fixed in `b75baa31` (`dm/host/hle_audren.c`).

## Profile

No `patches.py` and no title-specific rewriter cuts.

| Setting | Where | Why |
|---|---|---|
| `build v65536 1.0.1` | [`game.tsv`](game.tsv) | single `base` package at `v65536`; `.nup` meta version is `1.0.1`. Build IDs are from offset `0x40` of each NSO |
| `modules main subsdk0 subsdk1 sdk` | `game.tsv` | every module `main` imports from (`polar-tool profile-guess`); `subsdk0` is `GLSLC`, `subsdk1` is `NintendoSDK_movie` |
| `romfs_marker GAME0.DAT` | `game.tsv` | largest RomFS archive (`2.13 GB`) |
| `zip_store .dat:.png:.metallib` | `game.tsv` | carried over from [LEGO Star Wars: The Skywalker Saga](../010042D00D900000/README.md) |
| `mem_reserve 0x100000000`, `mem_alias 0x10000000`, `mem_stack 0x10000000`, `app_pool 0xCD500000`, `sys_resource 0x0` | `game.tsv` | `polar-tool profile-guess`: `main.npdm` declares 0 MB of system resource; standard 4 GB layout (`3328 MB` heap region) |
| `shader_groups /=romfs` | `game.tsv` | all RomFS files are flat `.DAT` archives at root |

## Archives and shaders

- **Legacy TT Games `.DAT` v-7 + `RFPK`:** Unlike *LEGO Star Wars: The Skywalker Saga* (CC4 v2 `.CC40TAD` with `OODL`/`DFLT`), all six `.DAT` archives here use the older little-endian `version = -7` (`0xfffffff9`) index with packed byte offsets (`(a << 8) | (flags >> 24)`), signed leaf name links (`-file_id`), and TT Games headerless `RFPK` compression — **no Oodle required**. Support was added to [`dm/gfx/tools/ttdat.py`](../../gfx/tools/ttdat.py) and [`tools-rs/crates/polar-containers/src/ttdat.rs`](../../../tools-rs/crates/polar-containers/src/ttdat.rs).
  - `GAME.DAT`: 21,000 entries (`751` `.nnx_shaders`)
  - `GAME0.DAT`: 14,824 entries (`1,833` `.nnx_shaders`)
  - `GAME1.DAT`: 20,126 entries (`270` `.nnx_shaders`)
  - `DLC1.DAT`–`DLC3.DAT`: 640 / 636 / 618 entries (`0` `.nnx_shaders`)
- **Split result** (read in place from the `.nup`, `polar-tool shader-split`, `J=2`, `DM_SPLIT_FILES`, `19.5 s`, Peak RSS `185 MB`, 0 `[RED]` lines):
  - **11,176 unique shaders**: 1,411 vertex, 9,765 pixel (0 compute)
  - Sources: 10,808 in `romfs` (`GAME*.DAT`), 368 in `main`
  - [`shader_pairs.tsv`](shader_pairs.tsv): 1,274 variation pairs (paired with cover pixel shader `009a12af340e080b`)
  - [`shader_facts.tsv`](shader_facts.tsv): 0 compute shader answer rows
  - [`pso_pairs.tsv`](pso_pairs.tsv): generated alongside the map (no supplemental pairs)
  - [`shader_files.tsv`](shader_files.tsv): written by `DM_SPLIT_FILES` for targeted split verification on-device

## Verified Android run

- **Device:** realme RMX3371 (Snapdragon 870 / Adreno 650, 7.3 GiB RAM, Android 14 / SDK 34), `dev.nxnative.android.exp@b75baa3`, Turnip `v27.0.0-R3_SD870-Opt_` (Mesa 27.0.0-devel, Vulkan 1.3.368).
- **Rendering & mode:** `[nvn] window origin upper left`, `[nvn] depth mode near=0 (as D3D / Metal)`, texture pool #2 (`262144` entries) at base `262144`. `369` graphics + `0` compute pipelines (`0 failed`, `367/367` rehydrated from cache).
- **Audio (fixed in `b75baa31`):** 32 kHz / 160-sample renderer (`48000 Hz` stereo AAudio output via host 3:2 resampling), `DeviceSink` ID `0x10` (`0x148` bytes, 6 inputs) correctly adopted over `I3dl2ReverbEffect` ID `0x13` (`0x0a0` bytes). Peak went from constant `32768` clipping noise to clean `12978–17698` of `32767`; render time mean `0.26–0.35 ms`, `catch-up renders 1`, `0` underruns after startup.
- **Performance & memory:** locked `30.0–30.1 fps` (`interval 2`, GPU busy p50 `12.3–13.7 ms`, ~`1751–1938` draws/frame). Image cache budget adjusted from `2273 MiB` (`usage 268 MiB`) to `690 MiB` (`usage 2231 MiB`) under load.

## Open

- Longer gameplay testing across levels, movies, and DLC archives (`DLC1.DAT`–`DLC3.DAT`).
- Add `depth_mode zero` to `game.tsv` (confirmed at runtime: `near=0`) and verify whether `subsdk0` (`GLSLC`) needs to remain in `modules` or can be dropped as on *Skywalker Saga*.
- Note on Android Prepare: `OodleNeed.java` matches `GAME0.DAT` and starts `OodleService` conservatively even though this title's `.DAT` v-7 archives use pure `RFPK` (no `OODL`).
- Run `polar-tool library-caps` (or `dm/tools/library_caps.py`) on the Android shader library and record feature/memory rows in [`readiness.tsv`](readiness.tsv).
