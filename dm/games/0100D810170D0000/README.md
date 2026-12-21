# Nine Sols (`0100D810170D0000`)

Base package v327680, display version 1.5 (the `.nup` meta block: Nine Sols, RED CANDLE GAMES CO., LTD.), SDK 18.3.2, NVN, Unity 2022.3.33f1 (IL2CPP), Wwise. The dump is one base package — no update or add-on packages in this `.nup` — holding four code modules (`main`, `rtld`, `sdk`, `subsdk0` = NintendoSDK_movie) and a RomFS of 1,017 files (5,380,288,640 bytes) all under `Data/`: 341 loose serialized files (119 `.assets` — `sharedassets*` and the levels — 95 `.ress`, `resources.assets`, `Data/Resources/unity default resources`), and 670 files under `StreamingAssets/` (the Addressables `aa/`: `catalog.json` and two UnityFS bundles — the 578 MB `defaultlocalgroup_assets_all_d02486a12686c23aa0b410df74d4eb20.bundle`, the profile's `romfs_marker`, and the unity-builtin-shaders bundle — plus the Wwise banks under `Audio/GeneratedSoundBanks/Switch`: 203 `.bnk` and 251 `.wem`). The profile was made from the user's own `.nup`, read in place (`dm/games/profile_guess.py` and the shader split on `<file>.nup:base/...` paths, no extraction); **bring-up is still open** — no Android run is recorded yet.

## What it needs

| Setting | Where | Why |
|---|---|---|
| `modules main subsdk0 sdk` | [`game.tsv`](game.tsv) | `main`, `subsdk0` (NintendoSDK_movie) and `sdk`; load order main, subsdk*, sdk (`rtld` is replaced by the host) |
| `romfs_marker StreamingAssets/aa/Switch/defaultlocalgroup_assets_all_....bundle` | `game.tsv` | the game's largest Addressables bundle (`Data/StreamingAssets/aa/Switch/defaultlocalgroup_assets_all_d02486a12686c23aa0b410df74d4eb20.bundle`), present in this build |
| `zip_store .assets:.bnk:.bundle:.dat:.resource:.ress:.wem` | `game.tsv` | the extensions whose files average at least 1 MiB in this RomFS (survey rule): already-compressed or large media/data files are stored, not re-deflated |
| `mem_reserve`, `mem_alias`, `mem_stack`, `app_pool` | `game.tsv` | survey values (`dm/games/profile_guess.py`): the NPDM declares 8 MiB of system resource (virtual address memory) and `main` sets a heap, so a 5 GB block with a large alias region; not measured on this game — confirm the heap request and alias split at bring-up (a heap-check run's `[mem] heap` line gives the request) |
| `sys_resource 0x800000` | `game.tsv` | the NPDM declares 8 MiB of system resource (read from this dump's `main.npdm`) |
| `shader_groups /Data/=data` | `game.tsv` | every RomFS file is under `Data/`; the split's Unity shaders are the `data` source group |
| `status bring-up` | [`readiness.tsv`](readiness.tsv) | the launcher warns that the game may stop or draw wrongly; no phone run is recorded yet (see Status) |

No game-specific host hook or rewriter cut is included at this stage: the build registered here is 1.5 (v327680), and any build-bound patch must wait for a run that shows what it fixes. `depth_mode` is unset; set it to `zero` only if a run or disassembly shows the game selecting near = 0.

## Shaders

The shaders are Unity's own: the Switch subprograms of the Shader objects in the serialized files under `Data/` and in the two Addressables bundles under `StreamingAssets/aa/Switch`, read by `shader_split.py`'s Unity jobs (`unityfs.py`, Unity 2022.3 layouts), plus the 11 GLSLC outputs embedded in `main`. The split reads **16,996 shaders** (8,452 vertex, 8,456 pixel, 1 geometry, 87 compute) with no `[RED]` lines: 16,985 from the `data` group and 11 from `main`. It makes 8,455 variation pairs and 87 compute answers; three single-stage vertex shaders are paired with a cover of two pixel shaders; [`pso_pairs.tsv`](pso_pairs.tsv) is empty. [`shader_files.tsv`](shader_files.tsv) lists the 23 RomFS files a shader was found in (the two bundles, `resources.assets`, the unity default resources and 19 `sharedassets*` files). The tables came from the `.nup` read in place; no game file was copied into the repository (the decoded shader package is in the work folder beside the `.nup`).

## Status

Profile, shader tables, docs and the Android game list are in place; the docs / Android game-list checks pass. Nothing has run on a device yet (**unverified on device / CI build pending**): the first Android run should follow [03-bringup](../../../docs/agents/03-bringup.md) on the 8 GB / Adreno 650 target (Turnip and the system driver) and confirm the heap request behind the survey memory rows, then visuals and input in play; `status` stays `bring-up` until then. The registered build is this dump's 1.5 (v327680); any other build gets a derived profile when its dump is in hand.
