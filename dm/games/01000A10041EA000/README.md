# The Elder Scrolls V: Skyrim (`01000A10041EA000`)

Base package `v393216` (display version `1.1.404` by its NACP, `.nup` meta version `1.1.404.0`, publisher `Bethesda`), Nintendo SDK 14.3.0, Bethesda Game Studios' Creation Engine on NVN. Modules `main` and `sdk` only. The `.nup` holds one `base` package: ExeFS `main`, `main.npdm`, `rtld`, `sdk`, and a RomFS of 195 files (`Data/` with the `Skyrim.esm` plugins and 89 `.bsa` archives, 75 of them Creation Club `cc*` content, `BatchFiles/`, and the per-language `Skyrim_*.ini` files).

Status: **bring-up open** — profile registered from the `.nup` read in place (`game.tsv`, `readiness.tsv`, shader tables, `shader_files.tsv`). No Android run has been made yet; no Android shader library has been built or measured.

## Profile

No `patches.py` and no title-specific rewriter cuts.

| Setting | Where | Why |
|---|---|---|
| `build v393216 1.1.404` | [`game.tsv`](game.tsv) | single `base` package at `v393216`; NACP display version is `1.1.404`. Build IDs from `polar-tool profile-guess` (`main=0c0cac3f…`, `sdk=2aef2cff…`) |
| `modules main sdk` | `game.tsv` | every module `main` imports from (`polar-tool profile-guess`); there is no `subsdk0` |
| `romfs_marker Data/Skyrim.esm` | `game.tsv` | the main plugin (249 MB) at the head of `Data/` |
| `mem_reserve 0x140000000`, `mem_alias 0x118000000`, `mem_stack 0x10000000`, `app_pool 0xCD500000`, `sys_resource 0x800000` | `game.tsv` | `polar-tool profile-guess`: `main.npdm` declares 8 MiB of system resource (virtual address memory) and `main` never sets a heap, so the game maps its own memory in a 5 GiB block with a 4.375 GiB alias region |
| `shader_groups /Data/=data` | `game.tsv` | every RomFS shader is in `Data/` |

No `depth_mode`, `fps_target` or `pad_layout` is set: none of the three was measured from a run of this build, so each stays open below rather than guessed into the profile.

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

- First Android Prepare and gameplay testing on SD870 (8 GB RAM, Turnip driver): verify the 5 GiB memory block `main` maps itself against the 8 GB limit, the Bink logo movie, audio, save handling, depth mode and frame pacing (no `depth_mode`/`fps_target` is asserted yet), and pad layout for a 3D first-person game.
- Build an Android shader library (`polar-tool vk-build`), audit with `polar-tool test-ondevice-shaders`, and record `library-caps` / memory rows in [`readiness.tsv`](readiness.tsv).
