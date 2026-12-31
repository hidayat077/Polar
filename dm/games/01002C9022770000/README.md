# Trails in the Sky 1st Chapter (`01002C9022770000`)

Packed `v458752`, display version 1.0.8 (the `.nup` meta block), SDK 21.4.4 (`NintendoSdk_nnSdk-21_4_4-Release`, `spec: NX`), NVN. Nihon Falcom's engine — the same as [Trails in the Sky 2nd Chapter](../01007A2027548000/README.md)'s, with the same `sdk` and `subsdk0` (`NintendoSDK_movie`) build IDs; only `main` differs. Published by GungHo Online Entertainment America, Inc. (`.nup` meta publisher). The container holds a single base package: ExeFS `main`, `main.npdm`, `rtld`, `sdk`, `subsdk0`, and a 90,231-file RomFS of 13.61 GiB.

Status: **bring-up open** — profile registered from the `.nup` read in place (`game.tsv`, `readiness.tsv`, shader tables). No Mac or Android run has been made yet; no Android shader library has been built or measured.

## Profile

No `patches.py` and no title-specific rewriter cuts.

| Setting | Where | Why |
|---|---|---|
| `build v458752 1.0.8` | [`game.tsv`](game.tsv) | the single package is `base` at `v458752`; the `.nup` meta block's version reads `1.0.8`. Module build IDs are from offset `0x40` of each NSO |
| `modules main subsdk0 sdk` | `game.tsv` | every module `main` imports from (`profile-guess` on the extracted ExeFS); `subsdk0` is `NintendoSDK_movie` |
| `romfs_marker movie_en/mp4/sora_1st_ed.mp4` | `game.tsv` | the 1st Chapter's ending movie, present in this RomFS (cf. `sora_2nd_ed.mp4` in the 2nd Chapter's profile) |
| `zip_store .bmp:.mp4:.otf:.png:.metallib` | `game.tsv` | carried over from the 2nd Chapter's profile (same engine and asset layout) |
| `mem_reserve 0x140000000`, `mem_alias 0x118000000`, `mem_stack 0x10000000`, `app_pool 0xCD500000`, `sys_resource 0x1000000` | `game.tsv` | `profile-guess`: `main.npdm` declares 16 MB of system resource (virtual address memory) and `main` sets a heap, so a 5 GB block with a large alias region; the heap check sizes the heap region from the heap the game asks for. The 2nd Chapter measured a 2.02 GB heap request on the Mac (its alias is `0x98000000`) — confirm this split on the first boot |
| `depth_mode zero` | `game.tsv` | as in the 2nd Chapter: the engine calls `nvnDeviceSetDepthMode` with near = 0 at boot. Not yet confirmed on this build |
| `shader_groups` (RomFS top-level groups) | `game.tsv` | the 2nd Chapter's groups, verified against this RomFS's top level (`asset/`, `asset_de/` … `movie_en/`, `system/` …) |

## Memory

- Carried over from the sibling profile until measured: the 2nd Chapter's allocator takes one 11.27 GB address region at boot (`0x2d1400000`, ten times `0x48200000`) and maps 0.40 GB of it in the first 15 s; on the Mac's 64 GB alias region that fits, on a phone-class alias region it does not ([2nd Chapter, Memory](../01007A2027548000/README.md#memory)). The prepared engine rule `sora_allocator_reservation` in [`dm/tools/engine_patches.py`](../../tools/engine_patches.py) lowers the multiplier for a small alias region; it is **not yet enrolled** via `patches.py` / `patches.toml`. Whether this build's allocator does the same, and where its heap request lands, is open ([Open](#open)).

## Files and shaders

- **RomFS:** 90,231 files, 14,618,417,178 bytes (13.61 GiB) inside the single package (`.nup` verified: 90,246 files in the package, 0 bad). Top level: `asset/` (44,109 files), `voice/` and `voice_en/` (17,196 each), `se/` (3,817), `vfx/` (1,757), `scene/` (1,135), the `script_*` / `table_*` language folders, `layout/`, `system/`, `bgm1/`–`bgm3/`, and `movie_en/mp4/` (the opening, ending, and logo movies).
- **Shaders:** the same GLSLC compiler outputs as the 2nd Chapter's — `.nvn` files under `asset/nx/shader/` plus a handful in `main`.
- **Split result** (read in place from the `.nup`, `polar-tool shader-split`, `J=2`, `178.4 s`, 0 `[RED]` lines):
  - **6,602 unique shaders**: 1,271 vertex, 5,294 pixel, 37 compute
  - Sources: 6,584 in `asset/`, 18 in `main`
  - [`shader_pairs.tsv`](shader_pairs.tsv): 1,271 variation pairs (paired with cover pixel shader `8016d3f74ef566e1`)
  - [`shader_facts.tsv`](shader_facts.tsv): 37 compute shader answer rows (one asks for 45,056 bytes of threadgroup memory, past Metal's 32 KB, as in the 2nd Chapter)
  - [`pso_pairs.tsv`](pso_pairs.tsv): generated alongside the map (no supplemental pairs)

## Open

- First boot and gameplay testing on Android (or Mac): verify the memory split (heap request vs the guessed alias region), `depth_mode zero`, and audio/movies. If this build takes the sibling profile's 11.27 GB allocator region, enroll `sora_allocator_reservation` (`dm/tools/engine_patches.py`) via `patches.py` and `patches.toml` (`tools-rs/crates/polar-nso-rewrite/data/game_patches/`).
- Only this package (`v458752` / 1.0.8) is registered; earlier versions and any DLC are not in this dump. No smoke route yet.
- Build an Android shader library and record `library_caps.py` / memory rows in [`readiness.tsv`](readiness.tsv).
