# The Witcher 3: Wild Hunt (`0100E67012924000`)

Base game 4.04b (`v262144`, the `.nup` meta block: The Witcher 3: Wild Hunt, CD PROJEKT S.A.), SDK 15.3.0.
REDengine 3 (Saber Interactive port), Havok, Wwise, NVN. Modules `main` and `sdk` only — this build has no
movie subsdk. This is the standard edition; the Complete Edition is
[0100A0800E9C4000](../0100A0800E9C4000/README.md) (update `v458752`, same display version and the same `sdk`
build `d5a1029a…`, a different `main` build, and no `readiness.tsv` — Mac-validated only). Rows this profile
carries over from it are marked unverified below.

Status: surveyed from the game's `.nup` (read in place, no extraction) and split for its shaders; not run on
the Mac host or on a phone yet (**unverified on device / CI build pending**). The memory, frame-rate and
depth rows are carried over from the Complete Edition profile, not measured for this `main` build.

## What it needs

| Setting | Where | Why |
|---|---|---|
| `mem_reserve 0xCA8000000`, `mem_alias 0xC80000000`, `mem_stack 0x10000000`, `app_pool 0xCD500000` | `game.tsv` | Carried over from the Complete Edition, where the Mac measured it: a DT_INIT_ARRAY constructor reserves a 48 GiB address region and later allocations use fixed offsets up to alias +48.97 GiB, so the alias region must hold 49 GiB (50 GiB here, as the Complete Edition takes on iOS); `mem_reserve` is the alias region plus the 640 MB the provisional layout had besides it. Unverified for this `main` build (`b151a224…`) — confirm the reservation at bring-up |
| `sys_resource 0x400000` | `game.tsv` | the NPDM declares 4 MB of system resource |
| `fps_target 60`, `present_interval game` | `game.tsv`, `hle_fpslock.c` | On-device testing showed `present_interval display` caused bad frame pacing (game ran too fast), while `DM_PRESENT_INTERVAL=game` restored normal speed by honoring the game's own present interval |
| `gpu_timestamps segment` | `game.tsv` | REDengine 3's native Dynamic Resolution Scaling reads per-segment GPU timestamp deltas; device testing with `DM_NVN_GPU_TS=segment` dropped GPU busy p50 from 41–42 ms to 26.5–28.7 ms (locked 29.7–30.0 fps with clean visuals) |
| `game_env DM_VK_SAFE_FDIV=0` | `game.tsv` | Adreno 650 A/B saved ~1.1–1.35 ms/frame (`abf2d97e/d6491dd1` −0.66 to −0.94 ms, water VS `a645b48a` with 37 divides in 2 loops −0.22 ms / −26%, `4c960b53` −0.10 ms, `7e064573` −0.10 ms) with clean visuals; `DM_VK_SAFE_RSQT` stays at default `1` |
| `depth_mode zero` | `game.tsv` | Carried over from the Complete Edition, where the game selects near-zero NVN depth (`nvnDeviceSetDepthMode`, log: "depth mode near=0"); offline pipeline bases use `main0_z`. Unverified for this `main` build |
| `shader_groups /bin/=bin /dlc/=dlc /content/=content` | `game.tsv` | the split's source groups by RomFS top folder, as the Complete Edition sets them |

No `pad_layout` is set (the Complete Edition sets none either). No game-specific host hook or rewriter cut is
included at this stage: the build registered here is 4.04b (`v262144`), and any build-bound patch must wait
for a run that shows what it fixes.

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
  in `shader_optional.tsv` so base-only dumps still prepare cleanly via `ShaderLibs.absentOptional`). Without the cache readers the split found only 563
  shaders (the `main` and `bin/` ones): `rdhs_shaders` and `fzlc_shaders` in
  [`dm/gfx/tools/shader_split.py`](../../../dm/gfx/tools/shader_split.py) read the caches (ported from
  upstream nxnative, with `dm/tools/tests/test_split_redengine.py`), and a REDengine 3 texture cache is
  skipped by its `HCXT` footer instead of being read whole. The tables came from the `.nup` read in place;
  no game file was copied into the repository (the decoded shader package is in the work folder beside the
  survey in `/tmp`, outside the repository).

## Status

Profile, shader tables, docs and the Android game list are in place; the docs / Android game-list checks
pass. Nothing has run on a device yet (**unverified on device / CI build pending**): the first Android run
should follow [03-bringup](../../../docs/agents/03-bringup.md) on the 8 GB / Adreno 650 target (Turnip and
the system driver) and confirm the 48 GiB reservation behind the carried-over memory rows, then visuals and
input in play; `status` stays `bring-up` until then.

## Open

- No Mac host run and no phone run: the boot, the carried-over memory/frame-rate/depth rows and the visuals are unverified for this build.
- `pso_manifest.tsv`, `bf_want.tsv` and a `vk_prewarm.bin` are not made yet (they come from Mac or phone runs).
- On-device shader prep (`scripts/test_ondevice_shaders.py`) is checked against a built Android shader
  library; none has been built for this game here (no APK build was requested).
