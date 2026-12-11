# Ys X: Nordics (`0100BAC01E57E000`)

Base game 1.0.3 (NCM version `v196608`, no update in the supplied package), SDK 17, publisher NIS America. Rendering is through NVN (`main` imports `nvnBootstrapLoader`; 21 GLSLC outputs are embedded in `main`).

**Status (current): provisional profile, bring-up open, but the game reaches gameplay on the phone** (30 fps before the frame-rate patch below, 60 fps with it; see [Frame rate](#frame-rate)). The profile was made straight from the `.nup` (nothing unpacked) with `dm/games/profile_guess.py`; its memory keys are guessed by rule, not measured.

## What was found

- **Modules.** `main` `c55f6b8a…`, `sdk` `71b1a025…`, plus `subsdk0` (`NintendoSDK_movie`, build `29b829cc…`) and `rtld`. The profile rewrites `main` and `sdk`; the host supplies `subsdk0`'s imports.
- **NPDM.** Declares 16 MB of system resource, and `main` sets a heap, so the profile uses the large `mem_reserve` / `mem_alias` split (guessed, not measured).
- **RomFS.** Folders `ai`, `asset`, `bgm`, `dialogue`, `movie`, `scene`, `script_*`, `se`, `system`, `table_*`, `ui_*`, `vfx`; `shader_list.txt` and `ui_shader_list.txt` name the shaders.
- **Shader tables.** Produced by `dm/gfx/tools/shader_split.py` reading the RomFS inside the `.nup`; `shader_groups` is a first guess (`/vfx/`, `/ui_`, rest).
- **Resolved: abort in `nninitStartup` (`main+0x8c2780`, Result `0x1003`).** The first phone run logged `SetHeapSize OOM: req 0x86c00000 > cap 0x8000000`: the guessed `mem_reserve` `0x140000000` left only a 128 MB heap region beside the 4.4 GB alias region. `mem_reserve`/`mem_alias` were then raised to the values in [`game.tsv`](game.tsv) (16 GB alias region, heap region `0x90000000` beside it), after which the game reaches gameplay on the phone.

## Frame rate

**60 fps** (30 on the Switch). Falcom's frame config is set by boilerplate blocks in the engine-init, Falcom-logo, menu/gameplay and per-scene setup functions: each stores 30 to the frame config's `+0x34` field on the object at `[main+0xb402e0]` (the minimum delta the game steps by, and the dynamic-resolution target) and passes 30 to the presenter object's `+0xd8` virtual call, which derives the present interval from it. [`patches.py`](patches.py) (`CUTS` for build `c55f6b8aefa54324c8e3debe0912c57c`) asks for 60 at those sites — the field store is the speedup fix (without it a 1/30 minimum delta would step the game twice as fast at 60 presents) — extending StevensND's hardware-tested 60 fps mod for this build (its menu-block pair and logo presenter arg) to the two remaining identical blocks in the engine-init and per-scene functions; the logo block's field store stays 30 as in that mod, and the logo screen itself still runs at its own 15 (the `+0x30` field every block sets right after, untouched). The profile follows the display ticks with the host's frame limit at 60 by default (`present_interval display`, `fps_limit 60` in [`game.tsv`](game.tsv); lower caps keep the game's speed). FPSLocker Warehouse likewise marks this build's dynamic-resolution, gameplay-speed and UI-speed issues solved (its config writes the fps target to `[main+0xc50788]+0x34` at every present). Verified in the rewriter's output (all seven cuts applied with their original words asserted); on-device confirmation of the 60 fps rate and game speed pending.

## Aspect ratio

**Wider than 16:9** (not yet checked on a phone). Game settings > Aspect ratio lists 21:9 ([`game.tsv`](game.tsv) `aspect` row; Screen shape comes with it, so a 19.5:9 phone window works the same way) and sets `DM_VK_PICTURE_ASPECT`: the present fits the game's 16:9 frame into that shape, and one observation gate on main `c55f6b8aefa54324c8e3debe0912c57c` ([`patches.py`](patches.py) `OBS`, host [`dm/host/android/ysx_wide.c`](../../../dm/host/android/ysx_wide.c), shared parts in `wide_shape.h`) gives the perspective cameras that ratio; 16:9 and any other main build run no callback, and a narrower picture is left as shipped. Wider keeps the vertical field of view (Hor+): more of the scene shows at the sides, nothing is stretched. Players re-Prepare once (the rewritten `main` gains the gate).

- **Site:** Falcom's camera update (`main+0x8ff49c`) switches on the camera's mode field (`+0x84`, from the scene's `mode` key; the loader at `main+0x8ffdb0` also fills width/height `+0xa8`/`+0xac`, `cam_fov` `+0x88`, `cam_dist` `+0x8c`). Its perspective arm (mode 1) computes aspect = (float)width/(float)height (`main+0x8ff698`), stores it to the stack parameter block (`main+0x8ff6bc`: fov at `+0x350`, aspect at `+0x354`, near 0.1/far 1000.0 at `+0x358`), scales the frustum corners with it (`main+0x8ff738`) and stores the matrix to the camera (`+0x0`). The gate sits on that store and widens `s8` before it executes, only on a frame aspect.
- **Not gated:** the orthographic arm (mode 0: a matrix from 1/width and 1/height at `main+0x8ff54c`) and the child-copy arm (mode 2, at `main+0x8ff5cc`), and the presenter's window/crop fitting (window builder sizes at `main+0x8a44e4`, the crop compare at `main+0x434624`, `nvnWindowSetCrop` at `main+0x8a4d24`) — the frame stays 16:9, only perspective projections widen. An orthographic (UI) camera therefore still stretches with the present fit; not measured.
- **Open:** on-device look at title, gameplay and menus (whether the gameplay camera runs mode 1, and how the orthographic UI reads at 21:9).

## Open

- Memory keys and shader groups are still provisional (the game reaches gameplay on the phone with them, but no measured `mem_used`/`readiness.tsv` rows have been recorded yet); see [03-bringup.md](../../../docs/agents/03-bringup.md).
