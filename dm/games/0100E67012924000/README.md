# The Witcher 3: Wild Hunt (`0100E67012924000`)

Base game 4.04b (`v262144`, the `.nup` meta block: The Witcher 3: Wild Hunt, CD PROJEKT S.A.), SDK 15.3.0.
REDengine 3 (Saber Interactive port), Havok, Wwise, NVN. Modules `main` and `sdk` only — this build has no
movie subsdk. This is the standard edition; the Complete Edition is
[0100A0800E9C4000](../0100A0800E9C4000/README.md) (update `v458752`, same display version and the same `sdk`
build `d5a1029a…`, a different `main` build, and no `readiness.tsv` — Mac-validated only). Rows this profile
carries over from it are marked unverified below.

Status: verified on device through boot, movies, main menu, save load, and an in-game outdoor forest scene
on Realme RMX3371 (Snapdragon 870, Adreno 650, 8 GB RAM, Android 14 SDK 34) with Turnip
`v27.0.0-R3 (SD870-Opt)` (Mesa 27.0.0-devel-lto, Vulkan 1.3.368) using the base game `.nup` (`v262144` /
4.04b, `0` DLC mounted). DLC shaders and wider gameplay soak (cities, combat, non-GPUPROF run) remain
untested on device; `status` stays `bring-up` until then.

## What it needs

| Setting | Where | Why |
|---|---|---|
| `mem_reserve 0xCA8000000`, `mem_alias 0xC80000000`, `mem_stack 0x10000000`, `app_pool 0xCD500000` | `game.tsv` | Carried over from the Complete Edition (a DT_INIT_ARRAY constructor reserves a 48 GiB address region; fixed offsets up to alias +48.97 GiB). Verified on device on this `main` build (`B151A224A429F9A7`) from runtime logs: 50 GiB -> 64 GiB Android floor, alias mapped up to +48.76 GiB, app pool 3.02 / 3.21 GiB |
| `sys_resource 0x400000` | `game.tsv` | the NPDM declares 4 MB of system resource |
| `fps_target 60`, `present_interval game` | `game.tsv`, `hle_fpslock.c` | Verified on device: `present_interval display` caused bad frame pacing (game ran too fast), while `present_interval game` restores normal speed/pacing (game requests interval 2 = 30 fps) with clean visuals |
| `gpu_timestamps segment` | `game.tsv` | REDengine 3's native Dynamic Resolution Scaling reads per-segment GPU timestamp deltas. Verified on device (`4f283d3b` and `8d59d5be`): activates automatically from profile (`counter timestamps: GPU time of their place in the submission`), dropping GPU busy p50 from 41–42 ms to ~26.5–32.5 ms depending on DRS resolution and locking ~29.7–30.0 fps in the forest scene |
| `game_env DM_VK_SAFE_FDIV=0 DM_VK_SAMP_DEFAULT_LINEAR=1` | `game.tsv` | `DM_VK_SAFE_FDIV=0` (A/B on `4f283d3b`, auto-load on `8d59d5be`): saves ~1.1–1.35 ms/frame (`abf2d97e/d6491dd1` terrain −0.66 to −0.94 ms, `4c960b53/bd3ba75c` sibling −0.10 ms, `a645b48a` water VS with 37 divides in 2 loops −0.22 ms / −26%) with clean visuals, raising DRS from `864x488..956x536` to `1008x568..1064x596` at 30.0 fps; `DM_VK_SAFE_RSQT` stays at default `1`. `DM_VK_SAMP_DEFAULT_LINEAR=1` (`37ca35ab`): Scaleform UI, fonts (`bfd75fb6`), bitmap UI (`478d2d14`), and YUV video (`d9fb497c`) bind `sid=0` unregistered; switching the unregistered-sampler fallback from `NEAREST` to NVN's default `LINEAR` fixes bloated/jagged UI & HUD text (matching Switch reference output) at locked 30.0 fps |
| `depth_mode zero` | `game.tsv` | Verified on device from runtime logs (`near=0`) on this `main` build (`B151A224A429F9A7`); offline pipeline bases use `main0_z` |
| `shader_groups /bin/=bin /dlc/=dlc /content/=content` | `game.tsv` | the split's source groups by RomFS top folder, as the Complete Edition sets them |

No `pad_layout` is set (the Complete Edition sets none either). Engine-wide `MATCH_STUBS` in
`dm/tools/engine_patches.py` (ported in `912a4747`) matches REDengine 3's histogram clear barrier on `main`
(`0xf58c9c`, barrier `0x864d80`); no per-build hook or cut is needed in `patches.py`.

## Files and shaders

- One `.nup` package, base only: `exefs/` (`main`, `main.npdm`, `rtld`, `sdk`) and a RomFS of 795 files
  (21,420,750,514 bytes) under three top folders — `bin/` (382 files: `bin/shaders/` with the loose
  `.fxobj`/`.glslobj` shader files, `bin/config/`, `bin/debug/`), `content/` (348: `content0`–`content12`
  and `patch0` bundles/caches, incl. the `shadernx.cache` shader caches and the largest file,
  `content/patch0/bundles/patch.bundle`, 2,457,691,273 bytes), `dlc/` (64) — and `commandline.txt` at the
  root. The profile's `romfs_marker` is the Complete Edition's `content/patch0/texture.cache`, present here too.
- The shaders are the GLSLC outputs in REDengine 3's caches — `content/content0/shadernx.cache` (8,186
  records) and `content/patch0/shadernx.cache` (9,841 records), each record {u64 hash, u8 1, u32 raw length,
  u32 stored length, one zstd frame holding one whole GLSLC output} ending at the index its `RDHS` version 3
  footer names, and `content/content0/staticshadernx.cache` (619 engine shaders: lighting, post-processing
  and every compute shader), whose `FZLC` chunks join before scanning — plus the 413 GLSLC outputs embedded
  in `main` and 150 loose `.fxobj` shaders under `bin/shaders/` (e.g. the speedtree `leaves_vs.fxobj`
  family). The base split found 13,596 unique shaders with no `[RED]` lines: 10,623 vertex, 2,897 pixel, 46
  compute, 22 geometry, 5 domain and 3 hull, first appearing 8,186 in `content0/shadernx.cache`, 4,228 in
  `patch0/shadernx.cache`, 619 in `staticshadernx.cache`, 413 in `main` and 150 in `bin/` (the small DLC shader
  caches under `content/patch0/dlc/` add no first appearance beyond those). Re-splitting with the two expansion
  DLCs — *Blood and Wine* (`0100E67012925001`, `dlc/bob/`) and *Hearts of Stone* (`0100E67012925002`, `dlc/ep1/`)
  — brings the profile to **18,005** unique shaders (compute 46, domain 9, geometry 22, hull 5, pixel 3,339,
  vertex 14,584; 14,584 variation pairs, 48 `shader_facts.tsv` rows incl. the 3 merged `shader_facts_manual.tsv`
  entries; `pso_pairs.tsv` is empty): 2,642 first appearing in `bob` and 1,767 in `ep1` (4,409 total, all listed
  in `shader_optional.tsv` so base-only dumps still prepare cleanly via `ShaderLibs.absentOptional`; base-only `.nup` with `0` DLC links works cleanly on device, while mounting DLC on device is not yet tested). Without the cache readers the split found only 563
  shaders (the `main` and `bin/` ones): `rdhs_shaders` and `fzlc_shaders` in
  [`dm/gfx/tools/shader_split.py`](../../../dm/gfx/tools/shader_split.py) read the caches (ported from
  upstream nxnative, with `dm/tools/tests/test_split_redengine.py`), and a REDengine 3 texture cache is
  skipped by its `HCXT` footer instead of being read whole. The tables came from the `.nup` read in place;
  no game file was copied into the repository (the decoded shader package is in the work folder beside the
  survey in `/tmp`, outside the repository).

## Verified on device

Tested on Realme RMX3371 (Snapdragon 870, Adreno 650, 8 GB RAM, Android 14 SDK 34) with Turnip
`v27.0.0-R3 (SD870-Opt)` (Mesa 27.0.0-devel-lto, Vulkan 1.3.368) and the base game `.nup` (`v262144` /
4.04b, `0` DLC mounted), through boot, movies, main menu, save load, and an in-game outdoor forest scene:

- **Shader library (`6241b024` / `7cef103b`):** boots cleanly into gameplay with 13,596 base shaders
  (`dmsh_vk.lib`, chain `0cbbad5f7362`, Vulkan chain `04d7cc7d1dce`). Runtime logs confirm
  `mem_reserve`/`mem_alias` (50 GiB -> 64 GiB Android floor, alias mapped up to +48.76 GiB, app pool
  3.02 / 3.21 GiB) and `depth_mode zero` (`near=0`) on `main` build `B151A224A429F9A7`.
- **HwOpus menu crash (`f6b91750`):** `HLE_FORCE_BIG` on Opus takeovers resolved the main menu
  `SIGSEGV`/`SEGV_ACCERR` on shallow guest stacks; 11 Opus decoders run cleanly in gameplay with 0 failed
  frames ([audio reference](../../../docs/reference/audio.md#hardware-opus-takeovers-overflowed-a-shallow-guest-stack-android)).
- **Histogram barrier, manual facts & pacing (`912a4747` / `984bfbc3`):** `present_interval game`
  (interval 2 = 30 fps) restored normal game pacing/speed with clean visuals.
- **Tessellation & type-2 `SeparateSamplerId` (`246a1fbd` / `85fe4356`):** terrain and water tessellation
  render cleanly (`patch_cp=1`, `OutputVertices 1` on `hs_c0`/`hs_c1`/`ds_c2`; `a645b48a`/`497b70d7` water
  tessellation) with no crashes or visual corruption
  ([rendering reference](../../../docs/reference/rendering.md#native-vulkan-tessellation-stage-1-and-dynamic-patch-control-points-android),
  [TES mode rewrite](../../../docs/reference/shaders.md#glslc-nvn1-domain-shaders-missing-vulkan-tes-opexecutionmode-android),
  [type-2 `SeparateSamplerId`](../../../docs/reference/shaders.md#type-2-separatesamplerid-handles-with-raw-ubo-sampler-ids-and-o0-only-texture-slot-android)).
- **REDengine 3 DRS timestamps (`4f283d3b`):** verified on `4f283d3b` and `8d59d5be`; activates
  automatically from `game.tsv` (`counter timestamps: GPU time of their place in the submission`), dropping
  GPU busy p50 from 41–42 ms to ~26.5–32.5 ms depending on DRS resolution and locking ~29.7–30.0 fps in the
  forest scene ([frame-rate reference](../../../docs/reference/frame-rate.md#gpu-timestamps-per-submission-segment)).
- **`game_env DM_VK_SAFE_FDIV=0` (`8d59d5be`):** verified via A/B on `4f283d3b` and profile auto-load on
  `8d59d5be`; saves ~1.1–1.35 ms/frame (`abf2d97e/d6491dd1` terrain −0.66 to −0.94 ms, `4c960b53/bd3ba75c`
  sibling −0.10 ms, `a645b48a` water VS with 37 divides in 2 loops −0.22 ms / −26%) with clean visuals,
  raising DRS from `864x488..956x536` up to `1008x568..1064x596` at 30.0 fps.
- **`game_env DM_VK_SAMP_DEFAULT_LINEAR=1` (`37ca35ab`):** confirmed on device that REDengine 3 / Scaleform
  UI binds `sid=0` unregistered (`ver=0, nreg=36`) on glyph text (`bfd75fb65cc56ac0`, `R8_UNORM` `swz=1(2,2,2,2)`),
  bitmap UI (`478d2d147784301f`), and YUV video (`d9fb497cdf31a9ad`), while `9d3aff22`/`c03b7730`/`8b80c7a2`
  only execute float `OpImageFetch` (sampler-filter independent). `DM_VK_SAMP_DEFAULT_LINEAR=1` completely
  fixed the bloated/jagged UI & HUD text (matching Switch reference output) with clean visuals and locked
  30.0 fps in-game. Integer-format textures remain guarded on `vka_samp_default()` (`VK_FILTER_NEAREST`).
- **Opt-in `DM_VK_TESS_MAX=1` benchmark (`9eebd705` / `12a62e42`, NOT set in `game.tsv`):** tested on
  `4f283d3b` (`=4` and `=1`) and `8d59d5be` (`clamp_one` `DM_VK_TESS_MAX=1` + profile `DM_VK_SAFE_FDIV=0`).
  All 3 TCS shaders (`0c96bcf31a95462f`, `8ede2caac38ea378`, `497b70d787925483`) patch cleanly (6 stores
  each) and recompile cleanly via `spv_cache_salt`. Combined `DM_VK_SAFE_FDIV=0` + `DM_VK_TESS_MAX=1`
  (`clamp_one`) cut `abf2d97e/d6491dd1` by **−1.55 to −1.62 ms (−19 to −20%)** vs initial baseline at
  matched DRS (`956x536`: `7.76 -> 6.22 ms`, `1064x596`: `8.20 -> 6.60–6.69 ms`, ~0.60 ms beyond
  `SAFE_FDIV=0` alone), pushing DRS up to `1080x608` and roughly halving dropped frames
  (`11–13 -> 6–8 / 300` even with `DM_VK_GPUPROF_SPLIT=1` active) with intact terrain silhouettes.
  `4c960b53` (`972` patches) stayed flat at `0.68 ms` under `clamp_one`: Turnip/NIR did not DCE
  `hs_c0`/`hs_c1`'s 2,125-line edge-length math across local `Function` vars + `OpBitcast` round-trips
  ([shaders reference](../../../docs/reference/shaders.md#opt-in-tcs-tessellation-level-clamp-and-scale-android)).

## Status

Base game plays into the forest test scene on Adreno 650 / Turnip with the fixes above; `status` stays
`bring-up` pending DLC on-device testing and wider gameplay soak.

## Open

- DLC (`0100E67012925001` Blood and Wine, `0100E67012925002` Hearts of Stone; 4,409 optional shader keys in
  `shader_optional.tsv`) is **not yet tested with DLC mounted on device**.
- Wider gameplay soak outside the forest test scene (combat, Novigrad/cities, non-GPUPROF run) and a run on
  the stock Adreno/system Vulkan driver remain untested.
- `pso_manifest.tsv`, `bf_want.tsv` and a `vk_prewarm.bin` are not made yet (they come from Mac or phone runs).
- No Mac host run yet.
