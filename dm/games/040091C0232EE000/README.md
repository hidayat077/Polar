# Persona 3 Reload (`040091C0232EE000`)

Switch 2 game: base package v65536 and update v262144 (the display version is not in the `.nup`: its meta block has no version record and it carries no control data, so the version stands in for the base row and `v262144` for the update row), Nintendo SDK 19.3.5 built for the Switch 2 (`spec: Ounce` in `sdk`), NVN2 231.16. Atlus / P-Studio's Unreal Engine 4.27.2 — `SDK MW+EpicGames+UnrealEngine-4_27_2` and PhysX 3.4 in `main`, project `xrd777` on the Sage platform (the pak and container names, `UE4CommandLine.txt` pointing at `../../../xrd777/xrd777.uproject`) — with CRIWARE sound, movies and fonts.

Profile made from a survey of the user's own `.nup`, read in place through `dm/tools/nup.py` (TOC and file streams only; the `.nup` was not unpacked or extracted anywhere; the survey script takes dump folders only, so the census, the imports comparison and the RomFS manifest were run on the `.nup`'s virtual paths), with the bring-up measurements and fixes of nxnative's profile for this title (the same update build and the same `.nup` layout): the Mac opening there verified the title (below); **Android bring-up is still open** here — no Android run has been made. The `.nup` stores every file raw (codec 0), so reading it in place costs no decompression.

**Mac opening verified (nxnative).** Tested on an Apple M6 Mac (16 GB, macOS 27.2.1) with the development host and a 1,957-key `--seen-shaders` Mac library (`DM_AUDIO=1`, 1920×1080): first-run online prompt, ATLUS / Unreal logos, H.264 opening movie, 3D title screen, main menu, New Game (Normal), 14 DLC notices, opening anime cutscene, and playable 3D Iwatodai Station during the Dark Hour (movement and camera verified, 0 non-library `[RED]` lines, 0 audio underruns over 60,000 callbacks, 0 missing shaders). No final Mac `.app`, full 32,293-shader library, or iOS `.ipa` build was made there either.

## Identity

- Title ID / program ID `040091C0232EE000` (`main.npdm` `ACI0`, 64-bit instruction set). Packages: one `base` (ExeFS only, version 65536), one `update/262144` (title ID `040091C0232EE800`) with ExeFS and the whole RomFS, and 14 add-on packages (`040091C0232EF001`…`040091C0232EF110`) with one empty placeholder file each (0 bytes), so the add-ons carry no content in this `.nup`. The meta block names the base `Persona 3 Reload`.
- `build` rows keyed by NSO build ID: base `main=84c2d129…`, update `main=d6c415c3…`; `subsdk0=413fe48b…` (NintendoSDK_movie) and `sdk=a8436a17…` are the same build in both versions. `rtld` is not loaded, as usual.
- Module sizes (loaded, update): `main` text/rodata/data 86.22/23.57/11.12 MiB with 30.08 MiB of bss; `sdk` 7.46/5.80/0.33 MiB; `subsdk0` 1.52/0.76/0.10 MiB.
- The host loads `main`, `subsdk0` (NintendoSDK_movie) and `sdk` — every module `main` imports from that the host does not supply itself ([`profile_guess.py`](../profile_guess.py)'s rule: `main` imports 1,084 symbols, only `nvnBootstrapLoader` of the NVN names). Confirm at the first boot.

## Frame rate

The game ships capped at 30 fps (`t.MaxFPS = 30`, `rhi.SyncInterval = 2`; measured in nxnative's bring-up). The shared Unreal console-variable rule writes `fps_target` into `t.MaxFPS` and `rhi.SyncInterval 1`, so the profile sets `fps_target 60`; `DM_FPS_TARGET=30` in the phone's `env.txt` keeps the game's 30. Measured on the M6 above (partial 1,957-shader library, Iwatodai Station): stock 30.0 fps (33.4 ms p50 frame); `fps_target 60`: 60.0 fps (16.62–16.76 ms p50 / 17.56–17.86 ms p95 frame, 1.54–1.64 ms submit+present, GPU 6.45–6.60 ms p50 / 7.74–8.62 ms p95, CPU 43–45% of one core at 1.08–1.23 W). Metal residency reached 3,255 MB in the station.

## Memory

- The NPDM declares 80 MiB of system resource (`sys_resource 0x5000000`, virtual address memory on), and `main` imports `nn::os::SetMemoryHeapSize`.
- Engage's 5 GB guest block with the Switch 2's 9 GB pool (`mem_reserve 0x140000000`, `mem_alias 0x118000000`, `mem_stack 0x10000000`, `app_pool 0x240000000`, `spec: Ounce` in `sdk`), as nxnative's profile carries it. On the Mac the host opens a 128 GiB alias region; Unreal reserves 62 GiB at alias `+0.06 GiB` from `main+0x1825f04` and maps about 2.26 GiB in Iwatodai Station. The rewriter's engine-wide Unreal rules cut the FMallocBinned3 constructor call and fit the region into the alias region (see [`game.tsv`](game.tsv)); **open:** the heap check with an iPhone-sized 4.375 GiB alias region aborts on the 62 GiB reservation before `nnMain` in nxnative (`ue_region.py` did not match `main+0x1825f04`), so the Android layout still needs the region check measured here.

## Files and shaders

- Update RomFS: 26 files, 23,114,921,802 bytes: `UE4CommandLine.txt`, `__rom`/`__chunks`, `Manifest_NonUFSFiles_Sage.txt`, two overlay PNGs under `xrd777/Content/NonUFS/`, and six version 11 paks beside six IoStore TOC v3 containers under `xrd777/Content/Paks/` (`pakchunk0-Sage` … `pakchunk5-Sage`, plus `global.utoc`/`global.ucas`).
- The paks' indexes and the containers are AES-256 (ECB) encrypted; the key is in `main` (a 32-byte window / the `UE_REGISTER_ENCRYPTION_KEY` callback's literals — `uepak.py` finds it, never printed). Pak files are stored or Zlib blocks. Only `pakchunk0-Sage.pak` (5,189 files) carries game content beyond the containers: `Engine/GlobalShaderCache-SF_GLSL_SAGE.bin` (10,406,102 bytes, Zlib), CRI `.awb` sound banks, `.usm` movies, `.ini` configs, fonts and localisation. `pakchunk1-Sage.pak` holds 1,098 `.awb`/`.usm` files, `pakchunk2` and `pakchunk4` a few `.ufont`, `pakchunk3`/`pakchunk5` name no file.
- The cooked packages are the IoStore containers' export bundles (TOC version 3, Zlib blocks, 64 KiB blocks; 19,206 + 57,733 + 1,828 + 8,780 + 6,761 + 27,611 bundles). `global.utoc` holds one chunk of each type 7/8/9 and no bundles.
- `romfs_marker xrd777/Content/Paks/pakchunk1-Sage.pak`, `zip_store .pak:.png:.ucas:.utoc:.metallib`.
- Shaders: **Unreal Engine 4.27.2 with `bShareMaterialShaderCode` off** — no `.ushaderbytecode` shader code archives (UE 4.27 numbers its IoStore chunk types otherwise, so `global.utoc`'s type 8/9 chunks are not UE 5 shader libraries). Each material's shaders are inline in its cooked package; the engine's global shaders are in `Engine/GlobalShaderCache-SF_GLSL_SAGE.bin`, as `LSLG`-prefixed NVN2 Sage records (including 8 ray-tracing modules in `S1`/`S2`/`S3` records with the older SDK 19 RTCore 56-byte outer header). `shader_split.py`'s `ue_legacy_jobs`/`ue_io_shaders` path reads them (`DM_OODLE_OOZ` answers the tables whose codes are Oodle-compressed on a PC builder; the phone's Prepare uses the game's own decoder), with separable pairs (every vertex shader made to link with any pixel shader). `shader_groups GlobalShaderCache=global #Engine/=engine #xrd777/=game`, as Mario & Luigi: Brothership's. A probe of the GlobalShaderCache alone found 2,400 valid LZ4-compressed LSLG records and 991 NVN2 control sections; nxnative's full split of this update extracted **32,293** unique shaders (4,373 vertex, 26,580 pixel, 1,261 compute, 71 geometry, 8 raytracing) with 0 unreadable files.
- Shader split of update v262144 with its `main`, read in place from the `.nup` (no extraction; `DM_OODLE_OOZ` answered the Oodle tables on this Linux builder): **32,293 unique shaders** in [`shader_map.tsv`](shader_map.tsv) — 4,373 vertex, 26,580 pixel, 1,261 compute, 71 geometry, 8 raytracing, sources game 29,540 / global 1,803 / engine 950 — with 0 `[RED]` lines and 0 unreadable files: exactly nxnative's census of the same update, now produced by this tree's split (the `ue_inline_shaders` Sage/RT fallback above). 8,746 variation pairs in [`shader_pairs.tsv`](shader_pairs.tsv) (plus the separable cover: every vertex shader paired with a cover of 2 pixel shaders, the engine combining stages per draw), 1,261 compute answers in [`shader_facts.tsv`](shader_facts.tsv), and an empty [`pso_pairs.tsv`](pso_pairs.tsv). The shaders exist only here as tables: upstream does not commit generated split tables (its `.gitignore` excludes them and its NSP script regenerates them per build), so this folder's tables are this tree's own output, not a copy. Found on this game: [A shaderless Unreal pak counted as one with shader code archives](../../../docs/reference/shaders.md#a-shaderless-unreal-pak-counted-as-one-with-shader-code-archives); [Inline Switch 2 LSLG shaders keep their Sage records](../../../docs/reference/shaders.md#inline-switch-2-lslg-shaders-keep-their-sage-records) (the SDK 19 RTCore metadata half of nxnative's entry is still open here: the 8 ray modules split but have no translator in this tree).

## What it needs

| Setting | Where | Why |
|---|---|---|
| `pad_layout full` | [`game.tsv`](game.tsv) | a 3D JRPG: free camera on the right stick, battle commands on the D-pad |
| `depth_mode zero` | `game.tsv` | the game sets near-zero NVN depth (`nvnDeviceSetDepthMode`); offline pipeline bases use `main0_z` (measured in nxnative's bring-up) |
| `fps_target 60` | `game.tsv` | the game ships at 30 fps (`t.MaxFPS 30`, `rhi.SyncInterval 2`); the shared Unreal rule writes 60 and interval 1 (measured in nxnative) |
| Engage's 5 GB guest layout with the 9 GB Ounce pool: `mem_reserve 0x140000000`, `mem_alias 0x118000000`, `mem_stack 0x10000000`, `app_pool 0x240000000`, `sys_resource 0x5000000` | `game.tsv` | nxnative's profile; the heap and region checks here still have to size the Android block (open below) |

Not set yet (bring-up's to find): `ue_texture_pool`, and whether the game's CPU-filled textures need `tex_flush_upload`/`tex_dirty_upload`.

## Found on this game

- [A shaderless Unreal pak counted as one with shader code archives](../../../docs/reference/shaders.md#a-shaderless-unreal-pak-counted-as-one-with-shader-code-archives): `pakchunk1/2/4-Sage.pak` hold no shaders, and `inline_shaders` counted them as pak-with-archives until it returned `None` for "neither".
- [Shader-code pools wired by the raw pool table](../../../docs/reference/memory.md#shader-code-pools-wired-by-the-raw-pool-table): UE 4.27's GPUScene upload compute shader (`b9363f8b98d7e3ca`) dropped its `PrimitiveSceneData` writes because its unified `0xe2` pool's address never admitted it (measured in nxnative; the `nvnMemoryPoolGetBufferAddress` admission ported here).

## Open

- Android bring-up: no run has been made here (Mac loop first, then the Android pack and a phone run on the system driver and Turnip). The heap and region checks still have to size the Android memory block; `ue_region.py` did not match `main+0x1825f04` in nxnative, so an iPhone-sized alias region aborts on Unreal's 62 GiB reservation there.
- No Android shader library has been built from these tables yet (the Vulkan chain build and `library_caps.py` rows are open), and the 8 ray-tracing modules have no translator in this tree (SDK 19 RTCore outer metadata, nxnative's `dmsh_rt` half not ported).
- Whether the 14 licence-only add-ons ever need content or shaders of their own.
- No Android shader library has been built, so [`readiness.tsv`](readiness.tsv) carries only the `status` row; add its feature/memory rows from a measured Prepare (`dm/tools/library_caps.py`).
- The prewarm list is empty until recorded from runs.
- iPhone: untested; no IPA has been built.
