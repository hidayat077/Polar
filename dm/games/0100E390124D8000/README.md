# Ys IX: Monstrum Nox (`0100E390124D8000`)

Base game 1.0.3 (`v196608`, the `.nup` meta block: Ys IX: Monstrum Nox, NIS America), SDK 11.4.3. Falcom's
engine, NVN, `subsdk0` = `NintendoSDK_movie`. Modules `main`, `subsdk0` and `sdk` (`subsdk1` is the GLSLC
module; the profile does not load it — see Modules below).

Status: surveyed from the game's `.nup` (read in place, no extraction) and split for its shaders; not run on
the Mac host or on a phone yet (**unverified on device / CI build pending**). The memory rows are survey
values from `dm/games/profile_guess.py`, not measured for this game.

## What it needs

| Setting | Where | Why |
|---|---|---|
| `mem_reserve 0x100000000`, `mem_alias 0x10000000`, `mem_stack 0x10000000`, `app_pool 0xCD500000` | `game.tsv` | The NPDM declares no system resource (no virtual address memory) and `main` sets a heap: a heap of at most the pool − 64 MB − 138 MB of far bss (counted as used memory), a 3328 MB heap region. Survey values, not measured — the heap check sizes the heap region at bring-up, and may need a `mem_used` row for the 138 MB bss |
| `sys_resource 0x0` | `game.tsv` | the NPDM declares no system resource: `IsVirtualAddressMemoryEnabled` is false, as on Horizon |
| `pad_layout full` | `game.tsv` | a 3D action RPG with a free camera on the right stick, as Ys X: Nordics sets it. Unverified here |
| `shader_groups /=root` | `game.tsv` | every shader is in `data.vfs` at the RomFS root (the loose `bgm/`/`movie/`/`savefile/` files hold none), as Ni no Kuni Wrath of the White Witch's are in its `data.vfs` |

No `depth_mode`, `fps_target`/`fps_limit` or `aspect` rows are set: Ys X: Nordics' frame-rate and wide-aspect
rows are gated to its own `main` build (`patches.py` cuts and the `ysx_wide` gate), and nothing here has run
yet to show what this build needs. No game-specific host hook or rewriter cut is included at this stage.

## Modules

`main` (build `4d33981b…`, 138 MB bss — far, in `profile_guess.py` terms), `sdk` (`2d369d99…`, the SDK
11.4.3 build 13 Sentinels shares), `subsdk0` NintendoSDK_movie (`507f19d1…`), `subsdk1` GLSLC (`4dd097b4…`)
and `rtld`. The profile loads `main subsdk0 sdk`: `profile_guess.py` leaves `subsdk1` out because `main`
takes nothing from it the host does not supply, and `main` holds no GLSL sources and no GLSLC outputs of its
own — its shaders are the precompiled `.shd` assets in `data.vfs` (below). If a run shows the game compiling
GLSL at run time through `subsdk1`, the module list and a `glslc_capture` belong here instead.

## Files and shaders

- One `.nup` package, base only: `exefs/` (`main`, `main.npdm`, `rtld`, `sdk`, `subsdk0`, `subsdk1`) and a
  RomFS of 112 files (3,273,022,458 bytes): `data.vfs` (2,680,829,973 bytes) at the root, 62 `.ogg` under
  `bgm/`, 40 `.webm` under `movie/` and 9 `.png` under `savefile/`.
- `data.vfs` is Falcom's VFS3 archive: 1,425 folders and 30,465 files (`.wav`, `.xtx`, `.it3`, `.tbb`, `.shd`
  and the rest), payload in stripped-zstd blocks (signed chunk sizes in the chunk table, negative for raw
  blocks; one raw stored type). It shares the 12-byte header, the 28-byte folder records and the 40-byte file
  records with Level-5's modern VFS3, but has only two table offsets after the file table (chunks, names; no
  dictionary table), record fields (name hash, name index, type, folder), and chunk lists in name order.
  `dm/gfx/tools/vfs3.py` learned this variant for this game (`falcom_shader_members`, detected structurally
  in `is_falcom` — Level-5 offsets do not validate on it); the split reads the `.shd` assets (189 files,
  in the VFS folders `nxshader` and `custom`) through it.
- The `.shd` assets are GLSLC compiler outputs (each starts with the GLSLC magic; `basic3p.shd` is a pixel
  shader, `basic3v.shd` a vertex one). The split found 127 unique shaders with no `[RED]` lines: 68 vertex
  and 59 pixel, all from `data.vfs`, none in `main` or a loose RomFS file; 68 variation pairs (the vertex
  shaders are single-stage, paired with a cover of one pixel shader); `pso_pairs.tsv` is empty and
  `shader_facts.tsv` holds only its header (no compute shaders). The tables came from the `.nup` read in
  place; no game file was copied into the repository (the decoded shader package is in the work folder
  beside the survey in `/tmp`, outside the repository).

## Status

Profile (including the Falcom VFS3 reader its split needed), shader tables, docs and the Android game list
are in place; the docs / Android game-list checks pass. Nothing has run on a device yet (**unverified on
device / CI build pending**): the first Android run should follow
[03-bringup](../../../docs/agents/03-bringup.md) on the 8 GB / Adreno 650 target (Turnip and the system
driver) and confirm the heap request behind the survey memory rows (and whether `mem_used` covers the
138 MB far bss), the loaded module list (`subsdk1`), then visuals and input in play; `status` stays
`bring-up` until then.

## Open

- No Mac host run and no phone run: the boot, the memory layout, the module list and the pad layout are unverified.
- `pso_manifest.tsv`, `bf_want.tsv` and a `vk_prewarm.bin` are not made yet (they come from Mac or phone runs).
- On-device shader prep (`scripts/test_ondevice_shaders.py`) is checked against a built Android shader
  library; none has been built for this game here (no APK build was requested).
