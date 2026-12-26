# Pokémon Pokopia (`0400A3A01EE4C000`)

A Switch 2 game: version 3.0.0, held as the base package (`v0`) of its `.nup` (the container has no separate update package), SDK 20.5.25 built for the Switch 2 (`Ounce`). Koei Tecmo's KTGL engine on NVN2, modules `main`, `subsdk0` (WebM movies) and `sdk`.

**Bring-up.** This profile was rebuilt from the 3.0.0 dump on 2026-12-21 (`main` build `24b7f2793553d9d274609fdd0db4b90f`; `subsdk0` and `sdk` keep the build IDs of the earlier profile). It has not run on a Mac or a phone with this build yet. The earlier Ver. 2.0.1 profile (`v655360`, `main` `76a489f3bd3642fa5e18bd83d32c98ba`), removed the same day, played on the Mac and on phones; its measurements below are marked as carried over from that build where they are not checked against this one.

## What it needs

| Setting | Where | Why |
|---|---|---|
| `mem_reserve 0x270000000`, `app_pool 0x240000000` | [`game.tsv`](game.tsv) | Donkey Kong Bananza's 9 GB layout. On Ver. 2.0.1 the game asked `SetHeapSize` for all of it (8.92 GB) and made its five memory pools (4,988 MiB) inside; what it touches is far less ([Memory](#memory)). The NPDM declares no system resource (`META +0x14 = 0`, checked in this dump) |
| `mem_used 0x5600000` | `game.tsv` | the rewritten modules take 82 MB, more than the default 64 MB that `SetHeapSize` checks the game's request against (Ver. 2.0.1's figure, carried over) |
| `pad_layout full` | `game.tsv` | |
| `res_levels 24b7f279… 0x2992390 34 …` | `game.tsv` | the dynamic resolution's size table and its nine level lists in this build's `main`: the host lowers the lists to fit `DM_WINDOW_SIZE` (the Android launcher's Game resolution) at load ([Render size](#render-size)) |

## Files

- A `.nup`, read in place (no unpacking): `base/exefs` (`main`, `main.npdm`, `rtld`, `sdk`, `subsdk0`) and `base/romfs`, plus one addon package. RomFS: the newer RDB (as ROMANCE OF THE THREE KINGDOMS 8 REMAKE's) under `motor_asset_re/KIDS_PLATFORM_OUNCE`, and a `LD_C0_R.BIN` / `LI_C0_R.IDX` LINKDATA pair at the RomFS root.
- The largest RomFS shader file is `0x38f972af.fdata` (2,560,389,883 bytes); three more `.fdata` files are 700–920 MB. A reader that decompresses a whole `.fdata` into memory does not fit an 8 GB phone ([Large compressed NUP files decompressed into memory](../../../docs/reference/memory.md#large-compressed-nup-files-decompressed-into-memory-android)).

## Shaders

- 131,505 in [`shader_map.tsv`](shader_map.tsv), split from this dump (`shader_split.py` on the `.nup`'s `base/romfs` and `base/exefs/main`): compute 3,156, domain 4,079, geometry 11, hull 694, pixel 105,607, vertex 17,958; sources: RomFS RDB files 130,804, other RomFS files 541, `main` 160. Against Ver. 2.0.1's map (131,426 keys) this version adds 92 keys and drops 13; the 160 `main` keys are the same keys at new offsets, and [`shader_facts.tsv`](shader_facts.tsv) is unchanged.
- Android builds a selected set only: the 8,162 keys in [`shader_seen.tsv`](shader_seen.tsv) ([Selected shaders](../../../android/SHADERS.md#selected-shaders)). That set is Ver. 2.0.1's playtest set minus the 12 keys this version no longer has; shaders this version adds are not in it until a run asks for them. A player's log names such a shader with `[RED] vk: shader <key> (program stage <n>) is not in the shader library`: add its key and stage to `shader_seen.tsv`.
- [`shader_first.tsv`](shader_first.tsv) is Ver. 2.0.1's first-start set minus the 3 keys this version no longer has (115 keys).
- No `pso_manifest.tsv` yet, so each start may log a red line for the missing seed list. In the Ver. 2.0.1 runs no draw waited on it.

## Render size

KTGL's dynamic resolution in this build's `main`, relocated by disassembly (the old build's table was at `main+0x2849658`):

- **The table:** 34 sizes at `main+0x2992390` (u32 widths, then the heights at `+0x2992418`, at the getters reached from `main+0x126fa80` / `+0x126fac0`). Level 0 is 960×540 and each level adds 32×18 up to level 30, 1920×1080; levels 31–33 are 2560×1440, 3840×2160 and 7680×4320.
- **The lists:** two selectors read them, around `main+0x247968` and at `main+0x247e98`, by `oe::GetOperationMode`, `oe::GetCurrentGraphicsScale` and a flag: docked at scale 1 `main+0x294bf00`, levels 24 down to 17 (1728×972 to 1472×828, 8 bytes); docked at scale 0 `main+0x294c4e0`, 30 down to 23 (8); handheld at scale 0 `main+0x294fe9d`, 20 down to 11 (10; `main+0x294fe94`, 9 bytes starting 20, 14, …, with the flag); scale 1 handheld `main+0x294fea7` (14 down to 6, 9) and `main+0x294c068` (10 down to 3, 8); scale 2 `main+0x294feb0` (12 down to 4, 9), `main+0x294c0a0` (8 down to 1, 8) and `main+0x294c370` (22 down to 15, 8). The lengths are the selectors' own (`mov w9, #7/#8/#9`, plus a `cinc` on the flag picks). No list starts at 720p, so `graphics_scale` rows cannot give it.
- **`res_levels`** (`loader.c` `levels_apply`): with `DM_WINDOW_SIZE=<w>x<h>` the host rewrites each list whose first level is larger than the size to start at the largest level that fits and step down from there; the log says `resolution: at most 1280x720 (level 10 of the game's 34, DM_WINDOW_SIZE=1280x720): 9 of 9 level lists lowered`. Phone 1080p and Original lower nothing. On Ver. 2.0.1 the lists lowered to start at level 10 (1280×720) gave a clean picture at about 31 fps where the game's own lists gave 23 fps on a Samsung S25 Ultra (Adreno 830, Turnip); lowering the table itself broke the terrain, so the maximum stays.
- **Open:** whether the selector's flag byte and lists behave as on Ver. 2.0.1 when the mode changes at run time (not followed there either), and the frame-rate fall over a long session reported on Ver. 2.0.1 (growing GPU particle dispatches; [A full barrier after every dispatch](../../../docs/reference/rendering.md#a-full-barrier-after-every-dispatch-android)).

## Memory

Measured on Ver. 2.0.1 (phone, Android, 2026-11-05; carried over, not re-measured on this build):

- Heap: `SetHeapSize` 8.92 GB (the pool less `mem_used`). Touched by the opening (42 s): 2.2 GiB of anonymous guest memory and 2.4 GiB of placed pool memory; 4.6 GB of the 8.92 GB. The heap's address space costs nothing until touched, so the 9 GB layout stays.
- Pools (census at present 1): 3,500 MiB `0x0a2` (`CPU_UNCACHED | GPU_CACHED | COMPRESSIBLE`; the general GPU heap), 500 and 400 MiB `0x022`, 332 MiB `0x022`, 256 MiB `0x062` (7,739 address queries).

## Android

- Not run on a phone with this build yet; verification pending. The Ver. 2.0.1 profile's notes (the Qualcomm driver's stall before the first Poke Ball on a new save, the frame-rate fall over a long session, a Pokémon with missing textures across placed-pool parts) are in [the reference docs](../../../docs/reference/rendering.md) and may or may not apply here.
- **Open, not ported:** the camera-aspect hooks and the native 4:3 variant. Ver. 2.0.1's `patches.py` fed `dm/host/android/pkp_aspect.c` from eight OBS sites in that `main` (`76a489f3…`) and cut three caves for the variant; none of those sites is relocated in this build's `main`, so this profile has no `patches.py`, no `aspect` row and no `variant` row. The game draws at its own 16:9 until the sites are found and validated (original-word checks, as the old `BINDING` rows required).

## Link Play on Android

Experimental phone-to-PC local wireless over IP ([issue #177](https://github.com/seedds/nxnative/issues/177)). This needs a host build with the optional co-op module and a compatible PC host. It does not provide Nintendo online services. The host mechanism is described once under [Opt-in LDN sessions and virtual UDP sockets](../../../docs/reference/services.md#opt-in-ldn-sessions-and-virtual-udp-sockets).

In the Android launcher, open the game's card menu, then **Game settings > Game > Link Play**. The profile's `link_play 1` enables this row; profiles without it have no row. Settings apply when the game next starts, so leave a running game before changing a connection.
