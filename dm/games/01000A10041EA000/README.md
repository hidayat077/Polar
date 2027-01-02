# The Elder Scrolls V: Skyrim (`01000A10041EA000`)

Base package `v393216` (display version `1.1.404` by its NACP, `.nup` meta version `1.1.404.0`, publisher `Bethesda`), Nintendo SDK 14.3.0, Bethesda Game Studios' Creation Engine on NVN. Modules `main` and `sdk` only. The `.nup` holds one `base` package: ExeFS `main`, `main.npdm`, `rtld`, `sdk`, and a RomFS of 195 files (`Data/` with the `Skyrim.esm` plugins and 89 `.bsa` archives, 75 of them Creation Club `cc*` content, `BatchFiles/`, and the per-language `Skyrim_*.ini` files).

Status: **bring-up** — profile (`game.tsv`, `patches.py`, `readiness.tsv`, shader tables, `shader_files.tsv`) and host fixes ported from upstream `nxnative`. Initial Android device test (RMX3371 / SD870 / TurnipZ v0.6.0 ZSR) booted and presented 2 frames before deadlocking on `NVN_COUNTER_TYPE_TIMESTAMP` counter-word polling (`MoviePlayer` spinning in `main+0xbffe50` waiting for `counter == 0`), now fixed in `vka_exec.c`; re-test on device pending.

## Profile

[`patches.py`](patches.py) (mirrored in `tools-rs/crates/polar-nso-rewrite` for on-device `:pack`) adds the upstream Havok startup thread guard: Skyrim starts `AsyncFileIOThread` and `InputThread` before installing its Havok thread listener, and late entry notifications can fill Havok's 16-entry memory-router table before `SaveLoad thread` registers (`Too many threads` trap in `hkFreeListMemorySystem.cpp` at `main+0x10a1d7c` on `1.1.404` / `main+0xf74578` on v0). The guard excludes both startup singletons from that listener by complete function match across v0 and `1.1.404`.

| Setting | Where | Why |
|---|---|---|
| `build v393216 1.1.404` | [`game.tsv`](game.tsv) | single `base` package at `v393216`; NACP display version is `1.1.404`. Build IDs from `polar-tool profile-guess` (`main=0c0cac3f…`, `sdk=2aef2cff…`) |
| `modules main sdk` | `game.tsv` | every module `main` imports from (`polar-tool profile-guess`); there is no `subsdk0` |
| `romfs_marker Data/Skyrim.esm` | `game.tsv` | the main plugin (249 MB) at the head of `Data/` |
| `mem_reserve 0x228000000`, `mem_alias 0x200000000`, `mem_stack 0x10000000`, `app_pool 0xCD500000`, `sys_resource 0x800000` | `game.tsv` | `main.npdm` declares 8 MiB of system resource and `main` maps its own memory; boot reserves through alias `+6.92 GiB` (`+6.79 GiB` observed on Android) and the opening carriage reaches `+7.11 GiB` |
| `shader_groups /Data/=data` | `game.tsv` | every RomFS shader is in `Data/` |
| `depth_mode zero` | `game.tsv` | `nvnDeviceSetDepthMode` selects near-zero depth at boot |
| `render_base 1600x900 1280x720` | `game.tsv`, `patches.py` | `DM_RENDER_SCALE=0.5`–`1.0` overrides Creation Engine dynamic resolution ratios (`main+0xbe1704`) with 4-pixel quantization while keeping HUD/menus at native resolution |
| `fps_target 60`, `present_interval display` | `game.tsv` | Skyrim initializes NVN present interval 2 and advances by elapsed time; display pacing enables 60 fps while keeping the launcher's 30 fps choice |

`pad_layout` remains open pending gameplay verification.

## Android bring-up fixes

- **Timestamp counter field (`vka_exec.c`, `nvn_mtl.m`, `t_nvn.c`):** Skyrim writes `1` into `NVNcounterData.counter` (`main+0xbffebc`), calls `nvnCommandBufferReportCounter(cb, NVN_COUNTER_TYPE_TIMESTAMP, addr)`, and two frames later spins in `main+0xbffe2c..0xbffe58` (`nn::os::YieldThread` / `svc 0xb(-1)`) until `counter == 0`. `vka_exec.c` previously wrote the non-zero timestamp into `rec[0]` unless `DM_GAME_RENDER_COND` was set, causing `MoviePlayer` to spin forever after frame 2 while `JobListManager` and `main` deadlocked waiting on it. `NVN_COUNTER_TYPE_TIMESTAMP` / `NVN_COUNTER_TYPE_TIMESTAMP_TOP` now always write `counter = 0`, matching Tegra X1 hardware and upstream `nxnative`.
- **Overlapping pitch-linear texture rows (`vka_tex.c`):** Skyrim's 1280×720 RGBA8 linear texture uses a 3840-byte stride (shorter than the 5120-byte texel row). `linear_copy_row` bounds linear uploads and `ReadTexels` to `t->L.size` (zero-padding bytes past storage end), and `vka_tex_writeback` refuses writeback when `row < width * bpb`.
- **Havok startup thread guard (`patches.py` + `polar-nso-rewrite`):** excludes `AsyncFileIOThread` and `InputThread` from the Havok thread listener across v0 and `1.1.404`.
- **3D render scale (`patches.py` + `polar-nso-rewrite`):** build-ID gated `FRAME_STEP` stub at `main+0xbe1704` (`BSGraphics::State::UpdateDynamicResolution`) applies `DM_RENDER_SCALE` (`0.5`–`1.0`) to `dynamicWidthRatio`/`dynamicHeightRatio` (`+0xf4`/`+0xf8`, with `NO_FSTEP` so display-mode FPS caps stay active) while `ISUpsampleDynamicResolution` upscales 3D to full display resolution and keeps HUD/menus native.

## Files and shaders

- **RomFS:** 195 files. `Data/Skyrim - Shaders.bsa` (116,485,026 bytes) is the only archive holding shaders; the other 88 `.bsa` archives hold meshes, textures, interfaces, sounds and voices, and the Creation Club `cc*` `.bsa`/`.esm`/`.esl` sets hold their own content. `Data/Video/BGS_Logo.bik` is the logo movie.
- **BSA + `.fxp`:** the splitters had no reader for Bethesda's `.bsa` archives, so the first full split found only the 53 shaders in `main` and none in the RomFS: the Switch port packs every compiled shader into one `.fxp` file (`shadersfx/shaders011.fxp`, the archive's single folder and file, version 105), where each record is a control section immediately followed by its code area, one single-stage shader per record (23,082 records: 3,463 vertex, 19,600 pixel, 19 compute; the records are not vertex/pixel pairs). [`bsa_entries`/`bsa_shaders`/`fxp_shaders`](../../../dm/gfx/tools/shader_split.py) now read that directory (24-byte folder records, the sequential folder data blocks, the file-name block; only `.fxp` members are read, the rest of the archive is left unread) in both splitters, with synthetic tests (`test_split_bsa.py`, `bsa_fxp_entries_are_scanned`); see [Bethesda BSA shader packages](../../../docs/reference/shaders.md#bethesda-bsa-shader-packages).
- **Split result** (read in place from the `.nup`, `polar-tool shader-split`, `J=2`, `DM_SPLIT_FILES`, **`11.0 s`**, Peak RSS `307,060 kB`, 0 `[RED]` lines):
  - **23,133 unique shaders**: 3,468 vertex, 19,645 pixel, 20 compute — 23,080 from `data` (23,082 `.fxp` records, 2 duplicate keys) and 53 from `main`
  - [`shader_pairs.tsv`](shader_pairs.tsv): 3,468 cover pairs (the single-stage vertex shaders paired with the one pixel shader `049c861bb16676e4` whose read locations cover all of theirs)
  - [`shader_facts.tsv`](shader_facts.tsv): 20 compute shader answer rows
  - [`pso_pairs.tsv`](pso_pairs.tsv): generated alongside the map (no supplemental pairs)
  - [`shader_files.tsv`](shader_files.tsv): written by `DM_SPLIT_FILES`; it names the one file, `Data/Skyrim - Shaders.bsa`
  - The targeted split (`DM_SPLIT_TARGETED=1`) reads 1 of the 195 RomFS files in `1.0 s` and its tables are the profile's byte for byte; the Python splitter's full split (37.0 s) reproduces the same five tables byte for byte.

## Open

- Re-test on SD870 (8 GB RAM, Turnip driver) after rebuilding the APK with the timestamp counter, overlapping linear-row, and Havok guard fixes: verify the Bink logo movie finishes, title menu and opening carriage ride render cleanly, audio/saves work, frame pacing (60/30 fps), and pad layout.
- Audit the Android shader library (`polar-tool test-ondevice-shaders`) and record `library-caps` / memory rows in [`readiness.tsv`](readiness.tsv).
