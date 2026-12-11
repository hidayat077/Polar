# Unravel Two (`0100E5D00CC0C000`)

Base version 1.0.1 (`v65536`), Nintendo SDK 6.4.0, NVN and FMOD. Coldwood's PhyreEngine (`Phyre::PRendering` throughout `main`). The host loads `main`, `subsdk0` (NintendoSDK_movie 6.4.0) and `sdk`; `subsdk1` (GLSLC) is not loaded, as `main` imports nothing from it that the host does not supply.

Profile made from a survey of the user's own `.nup`, read in place (no unpacking/extraction); its shader tables come from the kit reader added for it (see [Files and shaders](#files-and-shaders)). **Android bring-up reaches gameplay** (boot, title, and `shore` at 30.0 fps on Turnip / Adreno 650); retest with the 398 newly extracted compute shaders is pending a rebuilt APK matching the updated `inputs` digest. Mac and iPhone are untested.

## Identity

- Title ID / program ID `0100E5D00CC0C000` (NACP and NPDM `ACI0`, 64-bit), one `base` package, no updates or add-ons. Console meta version `1.0.1`.
- `build v65536 1.0.1` keyed by NSO build ID: `main=f04d4fe8bf580369c4a44a810645ece7`, `subsdk0=b2bfdeddd143de2d821031fe668d097b`, `sdk=e29be8ad6778527aa248310d0c71a8a5`.
- `main` 7,123,352 bytes stored (13,700,900 bytes loaded, but 0xabb90dc — 171 MiB — of bss); `subsdk0` 3,564,776 bytes, `sdk` 5,231,344 bytes, `subsdk1` (GLSLC) 4,151,613 bytes, `rtld` 7,391 bytes. `nvnBootstrapLoader` in `main` and `sdk` (NVN); FMOD strings in `main`.

## Memory

- NPDM declares **0 MB of system resource** (`sys_resource 0x0`, `IsVirtualAddressMemoryEnabled` false).
- `main` sets its own heap of at most pool − 64 MB − 171 MB of bss (its bss counted as used memory).
- Initial keys from `dm/games/profile_guess.py`'s rules (provisional, refine on a real boot; no `mem_used` row yet — it comes from the rewritten modules at bring-up): `mem_reserve 0xf0000000` (a 3072 MB heap region), `mem_alias 0x10000000`, `mem_stack 0x10000000`, `app_pool 0xCD500000`, `sys_resource 0x0`.

## Files and shaders

- RomFS: 22 files, 2,923,050,831 bytes.
  - `NVNKits/Data.kit` (1,509,189 bytes, `kit!` index) and `Data.kit.0` … `Data.kit.11` (12 parts, 2,364 MB in all): the PhyreEngine kit the game streams everything from. Parts hold whole entries; the first entry of `.1` … `.11` begins with a 6-byte header then an `RYHP` effect, and `.0` begins with a JSON-looking entry (`"variables"`) before its first effect at +137,405,320.
  - `NVN/Sounds/Switch/`: FMOD banks (`Master Bank.bank` 164 MB, `Music Bank.bank` 350 MB, `Master Bank.strings.bank`), and `NVN/Sounds/Pike/Pike.fspro.NVN.phyre` (2,607 bytes, `RYHPP`).
  - `NVN/V/*.mp4` (4 trailers) and `NVN/Video/video_info.txt`.
- `romfs_marker NVNKits/Data.kit`.
- **Shaders:** the NVN programs are in the `RYHP` effect entries of `Data.kit.0`, LZ4X-compressed in the kit ([kit archives](../../../docs/agents/01-extract.md#compressed-romfs-content): the `kit!` index names 22,268 entries across the 12 parts, 5.21 GB decompressed). `dm/gfx/tools/kit.py` reads the index and decompresses LZ4X; `shader_split.py`'s `kit_jobs`/`kit_shaders` scan each part's entries (a targeted split that wants a part runs its job), and `phyre_shaders` extracts both graphics (`GFX_MAGIC`) and headerless Maxwell compute stages. The split finds **2,629 shaders** in [`shader_map.tsv`](shader_map.tsv): 398 compute, 438 vertex and 1,793 pixel, all from `Data.kit.0` (`cs_kit.bin`/`ps_kit.bin`/`vs_kit.bin`), with 398 compute thread-group/shared-memory rows in [`shader_facts.tsv`](shader_facts.tsv), 876 variation pairs in [`shader_pairs.tsv`](shader_pairs.tsv), and an empty [`pso_pairs.tsv`](pso_pairs.tsv). The other parts' 11,109 `RYHP` entries are scene objects whose `!NVN` chunks hold no programs. The 438 vertex shaders are single-stage programs the split pairs with a cover of 2 pixel shaders. `subsdk1` is GLSLC, but `main` imports no `glslcCompile` symbol; no run-time compile path was needed for the tables.

## Frame rate

**60 fps** (30 on the Switch; the shore measurement at 30.0 fps above predates this). PhyreEngine's PRendering asks for present interval 2 at window creation (builder and setter in the window-init function at `main+0x71e160`) and again in its operation-mode handler (`main+0x6ed30`, through the setter wrapper at `main+0x720b80`); the window-recreate path (`main+0x720ba0`) only preserves the current interval. [`patches.py`](patches.py) (`CUTS` for build `f04d4fe8bf580369c4a44a810645ece7`) asks for interval 1 at those three sites, and the profile follows the display ticks with the host's frame limit at 60 by default (`present_interval display`, `fps_limit 60` in [`game.tsv`](game.tsv); lower caps keep the game's speed, as it steps by the time that passed — its present is followed by `nn::os::GetSystemTick`). FPSLocker Warehouse likewise marks this build as needing no patch above the interval change, with no internal-lock or gameplay-speed flag. On-device confirmation pending: the frame rate at 60 and a same-distance walk at caps of 30 and 60 are still to be measured on the phone.

## Open

- Retest on Android (Turnip and system driver where supported) with a rebuilt APK matching the 2,629-shader library (including the 398 compute shaders) to verify that the in-game graphical bugs caused by skipped compute dispatches are resolved.
- Memory keys above are `profile_guess`'s (held on Android: heap 2.98 GB of the 3.00 GB region); `mem_used` and `readiness.tsv` feature/memory rows (`dm/tools/library_caps.py`) still need to be recorded from a measured Prepare.
- Mac and iPhone: untested; no IPA has been built.

## Found on this game

- **Resolved: 398 compute shaders in `Data.kit.0` skipped by `phyre_shaders` ([PhyreEngine kit archives read no shaders](../../../docs/reference/shaders.md#phyreengine-kit-archives-read-no-shaders)):** `phyre_shaders` previously required `GFX_MAGIC` at the start of the code area, dropping all headerless Maxwell compute stages (`0` compute shaders in the initial 2,231-shader split). Adding headerless Maxwell compute validation (`_is_maxwell_cs`) extracts all 398 compute shaders (2,629 total, all 2,629 valid for `spirv-val --target-env vulkan1.3`).
- **Resolved: heap corruption (`+0x100000000` every `0x58` bytes) and `nvnBufferGetAddress` crash entering `shore` (in-game):**
  - **Cause:** before the 398 compute shaders were extracted, every particle-simulation compute dispatch was skipped on Vulkan. On frame 4 of `shore`, `main+0x419d0..+0x41a90` maps the emitter's 4-frame GPU→CPU readback ring (`emitter+0x108`) and reads unwritten NVN pool memory (`ldr w8, [x8]` → leftover floats such as `0x3f424000` / `0x3f6f4475`) into `emitter+0x80`. `main+0x3f924` sums `emitter+0x80` into `psys+0xc60`; when total > `0x01000000`, `next_pow2` reaches `>= 0x02000000` and the `BuildSortArgs` bitonic-sort loop (`main+0x45b68..+0x45f54`: `k <<= 8; while (k <= limit)`) overflows 32-bit `k` to `0` and loops forever past `mSortBuffers[32]` (`psys+0x1390..+0x1e8f`) in `0x58`-byte strides — first passing `psys+0x1eb0` (`(psys+0x1e90)+0x20`) to `nvnBufferGetAddress` (which caused the earlier `[RED] nvnBuffer*` / `h_nvnBufferGetAddress` crash), and then atomically incrementing `*(addr + 4) += 1` (`main+0x694f30`) across the heap until FMOD crashes on `+0x100000000`-corrupted pointers (`0x40... → 0x41...`, `0x75... → 0x76...`, `0x0 → 0x100000000`). In addition, `main+0xec40` (particle spawn evaluator) reads three uninitialized stack slots (`[sp, #4..#0xc]`) when curve evaluation (`+0x2f3f00`) returns non-zero, and the particle system constructor (`+0x37100..+0x377a0`) omits zeroing `mBucketCount[0..4]` (`+0xc60..+0xc73`).
  - **Fix:** [`patches.py`](patches.py) (`STUBS` for build `f04d4fe8bf580369c4a44a810645ece7`) guards `+0x41a90` (treats readback live counts `>= 65536` as `0`, passing valid counts through unchanged once compute shaders run), zeroes `[sp, #4..#0xc]` at `+0xec40`, and zeroes `mBucketCount[0..4]` at `+0x37760`. Verified on Turnip (Adreno 650): enters `shore` cleanly and runs at 30.0 fps (210–237 draws/frame, 1,894+ frames) with no crash and no `[RED] nvnBuffer*` line.
- **Host buffer-getter hardening ([Buffer getters dereferenced a pool that was never a pool](../../../docs/reference/nvn-objects.md#buffer-getters-dereferenced-a-pool-that-was-never-a-pool)):** triggered when the runaway `BuildSortArgs` loop above walked into `psys+0x1eb0`. The getters now validate the pool through the live-pool registry and ignore invalid objects with one `[RED]` line.
