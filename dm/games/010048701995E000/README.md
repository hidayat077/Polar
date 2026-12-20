# Luigi's Mansion 2 HD (`010048701995E000`)

Base game v0 (1.0.0; no update), SDK 16.2.4. Next Level Games' engine, rendering with **NVN** (`nvnBootstrapLoader`), Wwise sound and NPLN online; the remaster is Tantalus Media's. Modules `main`, `subsdk0` (GLSLC), `subsdk1` (multimedia) and `sdk`; `rtld` is replaced by the host. `main` is a **32-bit ARM program**, so the profile sets `arch 32`: on Android the modules are translated ahead of time to AArch64 (as Ni no Kuni Wrath of the White Witch's are).

**Status (current): provisional profile, booting on Android.** Written from an in-place survey of the `.nup` (nothing extracted), with its memory keys guessed by rule, not measured. On Android (realme RMX3371, Snapdragon 870 / Adreno 650, Turnip v27.0.0-R3, 2026-12-20) it boots and plays at a stable 30 fps at the game's present interval 2 after the ARM32 codec fix (`hle_codec.c`: the host called the sdk's software OpusDecoder directly, which faulted on the instruction fetch — see `git log`). With the frame-rate profile below (2026-12-21) it presents at 59.5–60.7 fps at normal game speed.

## Frame rate

The game requests present interval 2 (30 fps at 60 Hz) but advances by elapsed time, so the profile presents every display tick (`present_interval display`, `fps_target 60`) for 60 fps at the same speed. Upstream measured the A-1 arrival sequence at 24.00 s at 30 fps and 23.83 s at 60 on this build, with 59.7–60.0 fps outside Gloomy Manor; the Android run above (before these keys were set) held 30.0 fps with ~10 ms GPU time a frame, so the device has the headroom. `DM_PRESENT_INTERVAL=game` in env.txt restores the original cadence (upstream's launcher cap does too; here the cap is not applied without an engine limiter row, so display pacing presents every tick regardless). Measured on the phone the next day (2026-12-21, build eb9bdcec): 59.5–60.7 game frames a second at interval 1 over 15,000+ frames (GPU p50 ~8–11 ms), at normal game speed in play.

## What was found

- **Modules.** `main` `a71ec0b9…` (image 24.1 MB, bss 33.2 MB), `subsdk0` `858b30ec…` (GLSLC), `subsdk1` `4377f17b…` (multimedia), `sdk` `3ba78c25…` (nnSdk 16.2.4), `rtld` `280c0f18…`. `main` needs `glslc.nss`, `multimedia.nss` and `nnSdk.nss`.
- **32-bit ARM.** `main.npdm` META +0xc bit 0 is clear, and the modules' dynamic entries are 8 bytes (ELF32: tag + value as two 32-bit words). The profile's `arch 32` row has `scripts/pack_android.py` translate each module at pack time (`dm/tools/arm32_thumb.py` + `dm/tools/arm32_xlate.c`) instead of rewriting it with `patch_nso.py`, and the host runs the translated AArch64 through `dm/host/hle_arm32.c`, as for Ni no Kuni Wrath of the White Witch (`0100E5600D446000`). `dm/tools/nso_syms.py` reads 16-byte ELF64 entries, so `dm/games/profile_guess.py` stops on this game, and `scripts/build_ipa_from_nsp.py`'s survey `check_aarch64` refuses it (LNPANDY/NX2Apple#116).
- **NPDM.** Program ID `010048701995E000` (ACI0 +0x10), no system resource (META +0x14 = 0), so no virtual address memory.
- **Graphics.** `main` imports `nvnBootstrapLoader` and nothing of Vulkan, EGL or OpenGL. The `sdk` holds `NintendoSDK_NVN-16_2_4`.
- **GLSLC.** `main` imports `glslcCompile`, `glslcInitialize`, `glslcSetAllocator` and `glslcFinalize`; `subsdk0` is the GLSLC module that defines them.
- **Movie.** `subsdk1` is multimedia (`NintendoSDK_movie-16_2_4`, AVC codec); `main` imports 30 `movie::` functions, and the RomFS has 24 `.mp4` files.
- **Network.** `main` carries NPLN (`NintendoSDK_NPLN-1_19_0`, with its Google APIs, gRPC, OpenSSL, WebRTC and ngtcp2 builds) and imports `nn::socket` (35), `nn::ldn` (22), `nn::account` (17), `nn::nifm` (8), `nn::ssl` (4) and `nn::friends` (3).
- **Sound.** Wwise (`main`'s bank strings, 338 `.bnk` and 1,038 `.wem`), output through `nn::audio` (22 imports).
- **RomFS.** 2,964 files, 6.51 GB. `art/` is 2,935 files (6.06 GiB): 766 `.data` + `.dict` pairs (5,029 MiB of `.data`), `.wem` (596 MiB), `.bnk` (363 MiB), 24 `.mp4` (89 MiB); also `materials/material_new.data` (8.2 MiB), 25 `.config` files in `gameplayconfigfiles/`, `ini/buildinfo.ini` (CL 128620, built 2024-03-01) and `filemap.txt`, which lists every RomFS path.
- **Archives.** Next Level Games' own, beside the Wwise banks: `materials/material_new.dict` and the `art/` pairs are **revision 1** (the header starts `58 24 f3 a9 01 01`), not the revision 4 of Luigi's Mansion 3's that `nlg_dict` was written for. Each bundle/variant names its entry table by chunk, and the material records hold the programs' code and controls.
- **Shaders.** `materials/material_new.dict` indexes 491 programs in `material_new.data`, each an **HSOG** chunk (a 128-byte header, all code areas, then their control sections in matching order). `shader_split.py` reads them (`nlg1_shaders`, `nlg_hsog`, ported from upstream's revision-1 reader): **985 stages**, 491 vertex/pixel pairs and 3 geometry shaders. Upstream's GLSLC boot probe captured no run-time compilations, so the archive holds them all. The Android shader library was built from the split (985 shaders, 1,077 modules, every one valid for `spirv-val --target-env vulkan1.3`, 7.4 MB).

## What is guessed

| Setting | Why it is a guess |
|---|---|
| 1 GB block: `mem_reserve 0x40000000`, `mem_alias 0x10000000`, `mem_stack 0x10000000`, `app_pool 0xCD500000`, `sys_resource 0x0` | `profile_guess.py`'s rule for a game without a system resource that never sets a heap (`nn::os::SetMemoryHeapSize` is not imported). Nothing was measured; with `arch 32` the host does not size a block from them anyway (the fixed layout in `g_guest32_base`) |
| No `mem_used` | the modules without bss are about 51 MB; whether the rewrite's patch areas go over the default 64 MB was not computed |
| `modules main subsdk0 subsdk1 sdk` | the host's hooks and the imports: `main` takes GLSLC and movie functions the host does not supply |
| `zip_store`, `romfs_marker` | the rule (big or compressed file types; `filemap.txt` at the root) |
| No `pad_layout`, no `op_mode` | no file decides either: the default 2D layout, docked (upstream's verified profile sets `pad_layout full`) |
| `shader_groups /=romfs` | one group: all the shaders are in `materials/material_new.dict` (upstream names its group `root`) |
| `fps_target 60`, `present_interval display` | upstream's verified profile for this build (the game steps by elapsed time, so presenting every tick is 60 fps at the same speed); on Android it held 30.0 fps at interval 2 on 2026-12-20 and 59.5–60.7 fps at normal speed on 2026-12-21 |

## Open

- **32-bit ARM.** The AOT translation path (`arch 32`, `arm32_xlate` + `hle_arm32.c`) now runs these modules on Android (see Status); upstream also plays this build on macOS/iOS. The survey tools cannot read them.
- Beyond the boot above, the run-time keys (`render_cond`, `tex_flush_upload`, `tex_dirty_upload`, `core_preempt`, …) keep their defaults.
- The shader library is built but not played: no frame of the game has drawn with it (the 985 stages all translate and validate, which is not that they are the right programs for every draw).
- Online play (NPLN, `nn::ldn`) and the movie player (`subsdk1`) were not tried.
- No readiness rows (`readiness.tsv`): the game is not marked as supported on Android, and it is not in `nxGames`.
