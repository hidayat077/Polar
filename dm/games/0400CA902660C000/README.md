# Devil May Cry 5 (`0400CA902660C000`)

Switch 2 base package `v131072`, display version 1.1.0, Nintendo SDK 21.4.3 built for the Switch 2 (`Ounce`), NVN2. Capcom's RE Engine (the `re_chunk_*.pak` KPKA layout), with Havok and Wwise (the `VIA_MODULE_WWISELIB_V2022_1` module list in `main.moduleconfig`).

Profile made from a survey of the user's own `.nup`, read in place through `dm/tools/nup.py` (TOC and file streams only; the `.nup` was not unpacked or extracted anywhere); **bring-up is still open** — no Mac, iPhone or Android run has been made.

## Identity

- Title ID / program ID `0400CA902660C000` (`main.npdm` `ACI0`, 64-bit), one `base` package at NCM version 131072, no separate update or add-on packages in the `.nup`. The console meta block names it `Devil May Cry 5`, version `1.1.0`, publisher `CAPCOM`.
- `build v131072 1.1.0` keyed by NSO build ID: `main=bf763b253eea14c97b6c0d88cea6aaf8`, `subsdk2=5e5107c33c2dbda3f55deb1e455e33ec`, `sdk=1352b5ec49905e356da6c711ff55d9a9`.
- `main` 86,343,657 bytes stored (166,693,216 bytes loaded: text `0x74c61c0`, rodata `0xba8cd8`, data `0x1e88960`, bss `0x2976a0`); `rtld` is not loaded, as usual.
- `sdk` and `subsdk2` are the same builds as [Resident Evil 4](../0400569027BF4000/README.md)'s (`sdk` `1352b5ec…`, the movie module `subsdk2` `5e5107c3…`).
- The host loads `main`, `subsdk2` (NintendoSDK_movie 21.4.3) and `sdk`. `subsdk0` (the CUDA runtime: its exports are the `cu*` driver API) and `subsdk1` (NintendoSDK_DLSS 21.4.3) are not loaded: `main` imports nothing from either that the host does not supply (the same drop as Resident Evil 4's profile, from `profile_guess.py`'s rule). Confirm at the first boot.

## Memory

- The NPDM declares 20 MB of system resource (`sys_resource 0x1400000`, virtual address memory on), and `main` imports `nn::os::SetMemoryHeapSize`.
- Initial keys from `dm/games/profile_guess.py`'s rules for that combination (provisional, refine on a real boot; the heap check sizes the alias/heap split from the heap the game asks for): `mem_reserve 0x140000000`, `mem_alias 0x118000000`, `mem_stack 0x10000000`, `app_pool 0x240000000` (the Switch 2's 9 GB pool, `spec: Ounce` in `sdk`).

## Files and shaders

- RomFS: three files, 29,577,023,147 bytes.
  - `re_chunk_000.pak` (29,575,242,151 bytes): KPKA version 4 with the block table (feature `0x20`, as in PRAGMATA's PAKs), 74,302 entries.
  - `re_chunk_000.pak.patch_002.pak` (1,761,472 bytes): KPKA, 235 entries; a path hash in it overrides the base PAK's copy (`kpka_jobs` takes only the newest copy).
  - `natives/NSW2/runtime.args` (19,524 bytes, UTF-16LE `/Core/DefaultMemorySize:51200000` and the `VIA_MODULE_*` switches).
- `romfs_marker re_chunk_000.pak`, `zip_store .pak:.metallib`.
- Shaders: SDF definitions inside the KPKA PAKs (`shader_groups re_chunk=sdf`, as in Monster Hunter Rise, PRAGMATA and Resident Evil 4). `shader_split.py` read the `.nup` in place (no extraction) and found **103,322 shaders** in [`shader_map.tsv`](shader_map.tsv): 42,056 vertex, 47,327 pixel, 11,419 compute, 2,427 mesh, 30 geometry, 29 hull and 34 domain, all from SDF sources; 161,275 variation pairs in [`shader_pairs.tsv`](shader_pairs.tsv), 13,846 compute answers in [`shader_facts.tsv`](shader_facts.tsv), and an empty [`pso_pairs.tsv`](pso_pairs.tsv). **Resolved (split + job):** a census of all 2,427 mesh second headers showed 2,381 declare only the PrimitiveId output (byte `0x35` bit 0, attribute 0x60), 45 have no second header and one declares generics only. `mesh_facts()` now lays PrimitiveId out as plane `-3` (the translator's `NoOutput`: a written value no SPIR-V output takes, its count sets the store stride; the pixel shader reads the PrimitiveId built-in), so all 2,427 mesh programs have a layout; the regenerated [`shader_facts.tsv`](shader_facts.tsv) differs from the first split in exactly those 2,381 rows. Building them also needed the job's `stage_bank` ([NVN2 graphics stages reading their stage bank failed translation](../../../docs/reference/shaders.md#nvn2-graphics-stages-reading-their-stage-bank-failed-translation)). One mesh program (`311a2e78…`) still logs that its pixel shaders differ in flat inputs, so one per-primitive layout cannot serve them all; its layout is kept. **Open:** whether the built-in PrimitiveId on a Vulkan mesh draw equals the per-workgroup index the NVN program writes — for the first device run to confirm.

## What it needs

| Setting | Where | Why |
|---|---|---|
| `pad_layout full` | [`game.tsv`](game.tsv) | a 3D action game: the camera on the right stick, styles/weapons on the D-pad |
| 5 GB guest layout with the 9 GB Ounce pool: `mem_reserve 0x140000000`, `mem_alias 0x118000000`, `mem_stack 0x10000000`, `app_pool 0x240000000`, `sys_resource 0x1400000` | `game.tsv` | profile_guess's rules for a virtual-address-memory game that sets a heap on an Ounce `sdk`; provisional until the heap check measures it |

Not set yet (bring-up's to find, as on the other RE Engine titles): `depth_mode` (from the boot log's `nvnDeviceSetDepthMode` near value), the frame-rate keys, and whether RE Engine's CPU-filled small textures need `tex_flush_upload`/`tex_dirty_upload`.

## Open

- Bring-up: no boot run has been made (Mac loop first, then the Android pack and a phone run on the system driver and Turnip). The provisional memory layout, the dropped `subsdk0`/`subsdk1`, `depth_mode` and the frame-rate keys are all unmeasured.
- No Android shader library has been built, so `readiness.tsv` carries only the `status` row; add its feature/memory rows from a measured Prepare (`dm/tools/library_caps.py`).
- `pso_manifest.tsv` (the prewarm seed list) is empty until recorded from runs.
- iPhone: untested; no IPA has been built.

## Found on this game

- [Barycentric fragment shaders are not subgroup-rewritten (Android)](../../../docs/reference/shaders.md#barycentric-fragment-shaders-are-not-subgroup-rewritten-android): the first phone runs (2026‑12‑09, Turnip v27.0.0‑R3, realme RMX3371) reach the frame loop and crash in the driver at the title transition (fs `1a2932e4513227d0` with vs `796886dee8e6f06b`, only with the subgroup rewrites stacked) and again ~110 s later (fs `e2d0fdcf8f6b936f` with vs `5de2552e0e4abacb`, even with the module untouched, in both creation paths). The profile's `skip_fs` dropped `e2d0fdcf8f6b936f`'s draws until 2026-12-09 (row removed; phone retest pending — its dropped draws were the leading suspect for the black pre-title scene). On drivers without `VK_KHR_fragment_shader_barycentric`, `DM_VK_BARY_FALLBACK` lowers `BaryCoordKHR` loads to centroid weights in `prep_words` instead (flat-shaded manual interpolation), after the subgroup guard. Bring‑up past the title is otherwise open as above.
- [High IO locations overflow Turnip's location table (Android)](../../../docs/reference/shaders.md#high-io-locations-overflow-turnips-location-table-android): the next crash at the same transition, after `skip_fs` fired, in `tu_lower_nir` at `+0x4a3b3c` while making the pre-rasterization library of vs `fc31b4357ee82395` (skipping it moved the crash to vs `2566f165591ee751`): both write pad outputs at locations 73–75. `DM_VK_REMAP_HIGH_LOC` (default 1 on Turnip) remaps locations 64–75 below 32 in `prep_words`; the `skip_fs` row for `e2d0fdcf8f6b936f` was removed 2026-12-09 for a phone run without it.
