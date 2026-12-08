# Resident Evil Village Gold Edition (`0400B78024F7E000`)

Switch 2 base package `v0` (the display version is not in the `.nup`: its meta block has no version record and it carries no control data, so `v0` stands in), Nintendo SDK 20.5.15 built for the Switch 2 (`Ounce`), NVN2. Capcom's RE Engine (the `re_chunk_*.pak` KPKA layout), with Havok and Wwise (the `VIA_MODULE_WWISELIB_V2022_1` module list in `main.moduleconfig`, beside `VIA_MODULE_MOVIE`).

Profile made from a survey of the user's own `.nup`, read in place through `dm/tools/nup.py` (TOC and file streams only; the `.nup` was not unpacked or extracted anywhere, and no `.nsp` was involved); **bring-up is still open** — no Mac, iPhone or Android run has been made.

## Identity

- Title ID / program ID `0400B78024F7E000` (`main.npdm` `ACI0`, 64-bit), one `base` package at version 0 (ExeFS and RomFS) and one add-on package, `0400B78024F7F001`, with a RomFS only. The meta block names the base `Resident Evil Village Gold Edition`.
- `build v0 v0` keyed by NSO build ID: `main=328eee92f6891d596576ac495bb98c51`, `sdk=820cd7d096aac448693f504400cc2375`.
- `main` 108,823,573 bytes stored (text `0x9108730`, rodata `0x107462c`, data `0x3128e80`, bss `0x339180` loaded); `rtld` is not loaded, as usual.
- The host loads `main` and `sdk`. `subsdk0` (the CUDA runtime: its exports are the `cu*` driver API) and `subsdk1` (NintendoSDK_DLSS / NGX: its exports are the `NVSDK_NGX_*` API) are not loaded: `main` imports no symbol from either that the host does not supply (the same drop as [Resident Evil 4](../0400569027BF4000/README.md)'s and [Devil May Cry 5](../0400CA902660C000/README.md)'s profiles, from `profile_guess.py`'s rule). Confirm at the first boot, in particular whether the `sdk`'s NVN reaches the DLSS module by itself.

## Memory

- The NPDM declares 20 MB of system resource (`sys_resource 0x1400000`, virtual address memory on), and `main` imports `nn::os::SetMemoryHeapSize`.
- Initial keys for that combination — the same 5 GB layout the other RE Engine Switch 2 profiles start from, provisional until the heap check sizes the alias/heap split from the heap the game asks for: `mem_reserve 0x140000000`, `mem_alias 0x118000000`, `mem_stack 0x10000000`, `app_pool 0x240000000` (the Switch 2's 9 GB pool, `spec: Ounce` in `sdk`).
- `profile_guess.py`'s Unreal rule misfires here (a stray `UE4` string in `main`, plus `.pak` files and `nvnBootstrapLoader`): the RomFS and `main.moduleconfig` show RE Engine, so the RE Engine layout above is used, not its Unreal one.

## Files and shaders

- Base RomFS: three files, 25,945,468,483 bytes.
  - `re_chunk_000.pak` (25,356,870,501 bytes): KPKA version 4.2 with the block table (feature `0x20`), 114,884 entries.
  - `re_chunk_000.pak.patch_002.pak` (588,583,788 bytes): KPKA, 2,826 entries; a path hash in it overrides the base PAK's copy (`kpka_jobs` takes only the newest copy).
  - `natives/NSW2/runtime.args` (14,194 bytes, UTF-16LE engine switches: `/DefaultMemorySize:413138944`, `/PermanentMemorySize:536870912`, the `VILLAGE` telemetry names).
- Add-on RomFS: one file, `re_dlc_000.pak` (17,652 bytes, KPKA, 2 entries). It was not split: a program 0 profile's tables are the base game's (`pack_android.py` splits add-ons only for a program `n > 0`). Whether the DLC needs shaders of its own is open.
- `romfs_marker re_chunk_000.pak`, `zip_store .pak:.metallib`.
- Shaders: SDF definitions inside the KPKA PAKs (`shader_groups re_chunk=sdf`, as in Monster Hunter Rise, PRAGMATA, Resident Evil 4 and Devil May Cry 5). `shader_split.py` read the `.nup` in place (no extraction) and found **84,973 shaders** in [`shader_map.tsv`](shader_map.tsv): 32,466 vertex, 37,910 pixel, 12,637 compute, 1,780 mesh, 40 geometry, 46 hull and 94 domain, all from SDF sources; 133,127 variation pairs in [`shader_pairs.tsv`](shader_pairs.tsv), 14,417 rows in [`shader_facts.tsv`](shader_facts.tsv), and an empty [`pso_pairs.tsv`](pso_pairs.tsv). **Open:** two mesh programs (`9b1a032f…`, `bbdbb6d5…`) logged `[RED] … its pixel shaders differ in flat inputs, one per-primitive layout cannot serve them` — the same limitation as the mesh program noted on [Devil May Cry 5](../0400CA902660C000/README.md).

## What it needs

| Setting | Where | Why |
|---|---|---|
| `pad_layout full` | [`game.tsv`](game.tsv) | a first-person 3D game: the camera on the right stick, inventory and weapons on the D-pad |
| 5 GB guest layout with the 9 GB Ounce pool: `mem_reserve 0x140000000`, `mem_alias 0x118000000`, `mem_stack 0x10000000`, `app_pool 0x240000000`, `sys_resource 0x1400000` | `game.tsv` | a virtual-address-memory game that sets a heap on an Ounce `sdk`; provisional until the heap check measures it |

Not set yet (bring-up's to find, as on the other RE Engine titles): `depth_mode` (from the boot log's `nvnDeviceSetDepthMode` near value), the frame-rate keys, and whether RE Engine's CPU-filled small textures need `tex_flush_upload`/`tex_dirty_upload`.

## Open

- Bring-up: no boot run has been made (Mac loop first, then the Android pack and a phone run on the system driver and Turnip). The provisional memory layout, the dropped `subsdk0`/`subsdk1`, `depth_mode` and the frame-rate keys are all unmeasured.
- Whether the add-on (`re_dlc_000.pak`) needs shaders of its own in the tables.
- No Android shader library has been built, so [`readiness.tsv`](readiness.tsv) carries only the `status` row; add its feature/memory rows from a measured Prepare (`dm/tools/library_caps.py`).
- The prewarm list is empty until recorded from runs.
- iPhone: untested; no IPA has been built.

## Found on this game

No recorded findings yet.
