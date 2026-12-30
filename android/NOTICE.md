# Polar: license notice for the Android build

Polar (the Android launcher in `android/app` and the host it builds, `libnxhost.so`) is based on [nxnative](https://github.com/seedds/nxnative) by seedds,
which is MIT-licensed ([LICENSE](../LICENSE)).

**Frame generation uses ZeroFG 1.3 (Apache-2.0 OR GPL-2.0-or-later, used under Apache-2.0) with a GPL-3.0-or-later pacer.** By default the host links the
[ZeroFG 1.3](https://github.com/ZeroFGLabs/ZeroFG) engine subset vendored in [`dm/third_party/zerofg`](../dm/third_party/zerofg/ATTRIBUTION.md) (prebuilt SPIR-V shaders
included; no external `Lossless.dll` is required). Dual-licensed `Apache-2.0 OR GPL-2.0-or-later`; Polar uses it under Apache-2.0 (both license texts and GLSL shader sources
are kept in `dm/third_party/zerofg/`). The frame-generation pacer ([`dm/gfx/vk_android/vka_fg_pacer.c`](../dm/gfx/vk_android/vka_fg_pacer.c)) is ported to C from
[Eden](https://git.eden-emu.dev/eden-emu/eden)'s `frame_gen_pacer.cpp`, licensed GPL-3.0-or-later. `./gradlew apk -PnxZeroFg=false` builds an APK without ZeroFG;
`libnxhost.so` is still GPL-3.0-or-later as a whole due to compute mesh emulation (below), `vka_fg_pacer.c`, and the optional wide patches.

```text
ZeroFG — frame generation for mobile GPUs
https://github.com/ZeroFGLabs/ZeroFG
Copyright 2026 hy300leosquizz and the ZeroFG contributors
Version: 1.3.0 (commit 3103dd4, v1.3.0-29-g3103dd4)
Used under: Apache-2.0
Local changes: engine subset only (no host/ or legacy/), direct RGBA8 output enabled via CMake
```

**The on-device shader translator is pure-Rust `polar-xlate` (MIT + optional GPL-3.0-or-later).** Android APKs no longer bundle the .NET NativeAOT `libdmsh_xlate.so` binary.
Shader translation runs in-memory inside `libnxpack.so` via `polar-xlate` (`tools-rs/crates/polar-xlate*`): the six core crates (`polar-xlate-ir`, `polar-xlate-decoders`,
`polar-xlate-emit`, `polar-xlate-opt`, `polar-xlate-spv`, and `polar-xlate`) are MIT-licensed. The optional `polar-xlate-mesh-gpl` crate (Switch 2 Ampere task/mesh opcodes,
gated behind the opt-in Cargo feature `ampere-mesh-gpl`, default off) is licensed GPL-3.0-or-later ([COPYING.GPL-3.0](../dm/third_party/ryujinx/COPYING.GPL-3.0)). The legacy
C# translator (`dm/gfx/tools/dmsh_xlate_bin`) retained for macOS and iPhone shader builds still compiles
[`InstEmitAmpereMesh.cs`](../dm/third_party/ryujinx/src/Ryujinx.Graphics.Shader/Instructions/InstEmitAmpereMesh.cs), ported from
[switch2mac](https://github.com/azmasm/switch2mac)'s `nx2_lower` (from [Eglantine](https://github.com/djihads80/eglantine)), GPL-3.0-or-later, so that desktop binary remains a
combined work under the GPL (see [dm/third_party/ryujinx/README.md](../dm/third_party/ryujinx/README.md)); the shader libraries either translator produces are the games' own
shaders translated, not part of this code.

**Mesh draws through compute are GPL-3.0-or-later.** On a device without `VK_EXT_mesh_shader` the host draws NVN2 task and mesh programs through compute with
[`dm/gfx/vk_android/vka_memu.c`](../dm/gfx/vk_android/vka_memu.c), `vka_memu_spv.c`, `vka_memu_draw.inc`, `vka_memu_abi.h` and the passes in `memu/`, after
[Hokkaido](https://github.com/pavelgajdo/Hokkaido)'s compute mesh emulation (GPL-3.0-or-later; its #569 and #642), so every `libnxhost.so` is a GPL-3.0-or-later work as a whole.

File-backed memory pools (the launcher's per-game **RAM saver (uses storage)**, `DM_MEM_FILEBACK`) come from [Anka Native](https://github.com/EddizEge/AnkaNative)
v0.2.2 by EddizEge (MIT, "Copyright (c) 2026 EddizEge" with the MIT permission notice in [LICENSE](../LICENSE)): `dm/gfx/vk_android/vka_fileback.h` and its test
`dm/host/tests/t_android_fileback.c` as they were there, the "File-backed pools" part of `dm/gfx/vk_android/vka_mem.c` with its hook in `dm/gfx/nvn/hle_nvn.c`, and the
"Shader-code pools" part of `dm/gfx/nvn/hle_nvn.c` (`DM_VK_PLACE_SHADER_POOLS`, `DM_VK_SHPOOL_LOG`, `nvn_shader_code_readable`) with its hooks in the same file, fitted to
this host (here the default for every game on Android). Thanks to them.

Some fixes follow other projects' findings without copying their code: [kartnative](https://github.com/pahorema/kartnative) by pahorema (MIT) for
GPU-written sparse textures (`dm/gfx/vk_android/vka_tex.c`) and the per-primitive header of mesh programs (`dm/gfx/tools/shader_split.py`), and
[switch2mac](https://github.com/azmasm/switch2mac) by azmasm (MIT outside `nx2_lower`) for the SPIR-V mesh entry points marked in the translator.. The translator's handling of
atomics in `AstOptimizer.cs`, of else-ifs for SPIR-V and of TMML's negative LOD, and the Android gather bias, follow
[nx2android](https://github.com/shirai91/nx2android) by Tung Pham (MIT, as nxnative: "Copyright (c) 2026 seedds" and the MIT permission notice in
[LICENSE](../LICENSE)), with the TMML finding from yuzu #10234 (no yuzu code); the changes are listed in
[dm/third_party/ryujinx/README.md](../dm/third_party/ryujinx/README.md). Thanks to them.

The Legend of Zelda: Ocarina of Time's cheat file (`dm/games/0400486024DEC000/cheats/E0F3CCFAF50065AE.txt`) takes its list of game-data keys (which records hold the
rupees, the ammunition and the tokens) from [NX2navi-Trainer](https://github.com/Miragui/NX2navi-Trainer) by Miragui (MIT); no code of it is used: the pointer chain,
the record layout and the key function were found again in the game's code (the game note's "Cheats"). Thanks to them.

The launcher's gate on adb control commands (`AdbControl.java`, Settings › ADB control in `MainActivity.java` and `Prefs.java`) is ported from
[Anka Native](https://github.com/EddizEge/AnkaNative) 0.2.2 by EddizEge (MIT: "Copyright (c) 2026 seedds", "Copyright (c) 2026 EddizEge" and the MIT permission notice
in [LICENSE](../LICENSE)). Thanks to them.

The texture pool's read reports (`DM_VK_POOL_FB`: `vka_spv_pool_fb` in `dm/gfx/vk_android/vka_spvpatch.c`, "Texture pool reads" in `vka_tex.c`) follow the design of
[Anka Native](https://github.com/EddizEge/AnkaNative) 0.2.2's texture-use feedback by EddizEge (MIT: "Copyright (c) 2026 seedds", "Copyright (c) 2026 EddizEge" and the MIT
permission notice in [LICENSE](../LICENSE)): a bit per texture ID set before each read of the pool, the bitmap copied out and cleared at each submission's end. Written
anew for this host, which rewrites the modules at pipeline time instead of in the shader library. Thanks to them.

The on-device packer is a pure-Rust native library (`lib/arm64-v8a/libnxpack.so`, built from `tools-rs/crates/polar-android-jni`, MIT) paired with lightweight metadata
(`assets/pack/meta.zip`, `meta/manifest.tsv`, and `version.txt`); CPython, `python.zip`, `tools.zip`, and `python-lz4` are no longer bundled in the APK.
`libnxpack.so` statically links [Capstone](https://www.capstone-engine.org/) 5 via `capstone-sys` (BSD-3-Clause) alongside its MIT/Apache-2.0 Rust dependencies.
The APK also retains `lib/arm64-v8a/libSPIRV-Tools-shared.so` (SPIRV-Tools, Apache-2.0), `lib/arm64-v8a/libarm32_xlate.so` (MIT, Polar), `lib/arm64-v8a/libzstdlegacy.so`
(Zstandard legacy decoder, BSD), and `lib/arm64-v8a/libzbicdec.so`, which decodes the ZBIC segments of system 22.0.0+ modules: [Zstandard](https://github.com/facebook/zstd)
1.5.7's decoder by Meta (BSD; zstd is BSD or GPL-2.0, the BSD terms are taken), unmodified, with an independent reader of ZBIC's entropy tables and the ZBIC frame magic
(MIT, Polar), written from a description of the format with no code from any other ZBIC implementation ([dm/third_party/zstd-zbic](../dm/third_party/zstd-zbic/README.md),
zstd's licence in its `LICENSE`). Thanks to [Atmosphère](https://github.com/Atmosphere-NX/Atmosphere) and Yannik Marchand's [zbic](https://github.com/kinnay/zbic) for
discovering and documenting the format. On a PC or Mac the host Python packer may instead use the zbic package from PyPI (GPL-2.0), which the user installs
(`android/environment.yml` lists it); it is not in the APK.

The Upscaler choice **SGSR 1** (`DM_VK_NDSR=4`) runs Qualcomm's [Snapdragon Game Super Resolution 1](https://github.com/SnapdragonStudios/snapdragon-gsr),
ported to a compute shader in [`dm/gfx/vk_android/sgsr/ndsr_sgsr.comp`](../dm/gfx/vk_android/sgsr/ndsr_sgsr.comp) and built into the host as SPIR-V
(`dm/gfx/vk_android/vka_ndsr_sgsr.h`); the Screen scaling choice **SGSR 1** (`DM_VK_PRESENT_SCALE=sgsr1`) runs the same filter as the fragment shader
[`sgsr/present_sgsr.frag`](../dm/gfx/vk_android/sgsr/present_sgsr.frag) (`dm/gfx/vk_android/vka_present_scale.h`). The filter is in `sgsr/sgsr1.h` and `sgsr/sgsr1_body.h`, which both include. Under the BSD 3-Clause License:

> Copyright (c) 2023, Qualcomm Innovation Center, Inc. All rights reserved.
>
> Redistribution and use in source and binary forms, with or without modification, are permitted provided that the following conditions are met:
>
> 1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following disclaimer.
> 2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the following disclaimer in the documentation
>    and/or other materials provided with the distribution.
> 3. Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote products derived from this software
>    without specific prior written permission.
>
> THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
> IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE
> LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE
> GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
> LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

The shader file itself carries Qualcomm's 2025 header of the file it was ported from (`sgsr1_shader_mobile_edge_direction.frag`, SPDX-License-Identifier: BSD-3-Clause). Thanks to them.

The Vulkan replay's stand-in for NVN2's DLSS (`dm/gfx/vk_android/vka_dlss.c`) runs Qualcomm's [Snapdragon Game Super Resolution 2](https://github.com/SnapdragonStudios/snapdragon-gsr)
(GSR2) 3-pass shaders, adapted to compute passes in [`dm/gfx/vk_android/gsr2`](../dm/gfx/vk_android/gsr2/LICENSE) and compiled into the host (`gsr2/vka_gsr2_spv.h`):
Copyright (c) 2023-2024, Qualcomm Innovation Center, Inc. All rights reserved, under the BSD-3-Clause license, whose full text, conditions and disclaimer are in
[`dm/gfx/vk_android/gsr2/LICENSE`](../dm/gfx/vk_android/gsr2/LICENSE) and apply to the shaders in source and binary form. Its FSR 1 mode uses AMD's FidelityFX FSR 1
headers (MIT, [dm/third_party/fidelityfx-fsr1](../dm/third_party/fidelityfx-fsr1/LICENSE.txt)), as the present's FSR 1 does. Its FSR 3.1 mode (`vka_fsr3.c`) runs AMD FidelityFX
Super Resolution 3.1's upscaler passes from the FidelityFX SDK 1.1.4, compiled to SPIR-V (`dm/gfx/vk_android/fsr3/*.h`): Copyright (c) Advanced Micro Devices, Inc., under the MIT
license in [dm/third_party/fidelityfx-fsr3](../dm/third_party/fidelityfx-fsr3/LICENSE.txt).

Frame generation shaders are built into `libnxhost.so` via ZeroFG 1.3; no external `Lossless.dll` is needed or loaded.

Custom GPU drivers are never in this repository or in an APK either. The launcher's **Download…** (`DriverFetch.java`) fetches a driver zip only when the user
taps it, from the public GitHub release pages of [MrPurple666/purple-turnip](https://github.com/MrPurple666/purple-turnip),
[K11MCH1/AdrenoToolsDrivers](https://github.com/K11MCH1/AdrenoToolsDrivers), [whitebelyash/freedreno_turnip-CI](https://github.com/whitebelyash/freedreno_turnip-CI),
[Weab-chan/freedreno_turnip-CI](https://github.com/Weab-chan/freedreno_turnip-CI), [crueter/GameHub-8Elite-Drivers](https://github.com/crueter/GameHub-8Elite-Drivers)
and [StevenMXZ/Adreno-Tools-Drivers](https://github.com/StevenMXZ/Adreno-Tools-Drivers);
thanks to their authors. Each download keeps its own licence: Mesa's Turnip driver is MIT-licensed, Qualcomm's Adreno driver binaries are proprietary.

**The optional Mario Kart World camera and 2D layer aspect (`dm/host/android/mkw_wide.c`, with the five gates in `dm/games/0400C3F00006E000/patches.py`) is GPL-3.0-or-later.**
The sites (the camera aspect stores, DrawInfo's projection getter calls and the rows read of 1.8.0) and the idea of widening a view's aspect where it is stored and keeping the 2D layer in the middle 16:9 come from adriadam10's [mkw-recomp](https://github.com/adriadam10/mkw-recomp) (MIT; `recomp/patches-mkw-180.txt`, `runtime/core/boot/patches.c`). The Android file re-expresses them as host callbacks on rewriter gates (the original instruction of a site is a branch in two cases, so the gates sit on the instruction before it), keeps the game's frame 16:9 and adds the vertical field-of-view correction for pictures narrower than 16:9. It lives under `dm/host/android/` so the Mac and iPhone builds do not include it.

**The optional Ocarina of Time camera and 2D layer aspect (`dm/host/android/oot_wide.c`, with the eight gates in `dm/games/0400486024DEC000/patches.py`) is GPL-3.0-or-later.**
The camera, HUD, movie and save picture sites (the UI, movie and matrix sites are Ivan0xFF's, the save picture and the narrow-screen HUD Hookshot's own) and the idea of replacing the 16:9 ratio where the projection is read come from Jbuck7's GameBanana mod 737495 (Ocarina of Time 1.1.1 ultrawide), carried to the
NX2navi patch list `patches-v111.txt` by Ivan0xFF (MIT) and to [`nx2/oot_wide.py`](https://github.com/NotRexed/Hookshot) of Hookshot by NotRexed (GPL-3.0). The Android file re-expresses
them as host callbacks on rewriter gates and adds the vertical field-of-view correction for pictures narrower than 16:9. It lives under `dm/host/android/` so the Mac and iPhone builds do not include it.

**The optional Donkey Kong Bananza camera and 2D layer aspect (`dm/host/android/dkb_wide.c`, with its gates in `dm/games/040074A01BF12000/patches.py`) is GPL-3.0-or-later.**
The idea of changing the scene camera's aspect and of scaling the UI projection where it is copied into the draw info (two of their four sites, `main+0x45f9dc` and `main+0x803c94`, are the layout projection setups gated here) come from the `dkbwide` patch set of Lucas-blip-png's
[dkb-pc-recomp](https://github.com/Lucas-blip-png/dkb-pc-recomp) (`recomp/patches-dkb458752.txt`, GPL-3.0). The Android file re-expresses them as host callbacks on rewriter gates, reads the camera's
values where the game uses them, squeezes the UI into the middle of the unchanged 16:9 frame instead of widening it, and adds the vertical field-of-view correction for pictures narrower than 16:9.
It lives under `dm/host/android/` so the Mac and iPhone builds do not include it. The shared parts of both games' callbacks are in `dm/host/android/wide_shape.h`.

**The optional Mario Tennis Fever camera and 2D layer aspect (`dm/host/android/mtf_wide.c`, with its gates in `dm/games/0400D4201C6EA000/patches.py`) is GPL-3.0-or-later**, as it
builds on the shared `dm/host/android/wide_shape.h`. Its game sites (the display layout setter's aspect store, the camera's fovy loads and the layout projection setup) were found by
disassembly of the game's own `nro0` here. Its two nn::ui2d sites and the full-canvas pane rule are those of the Mario Kart World file above (the same SDK code), whose idea comes from
adriadam10's [mkw-recomp](https://github.com/adriadam10/mkw-recomp) (MIT). It lives under `dm/host/android/` so the Mac and iPhone builds do not include it.

**The optional Unravel Two camera aspect (`dm/host/android/unravel_wide.c`, with its five gates in `dm/games/0100E5D00CC0C000/patches.py`) is GPL-3.0-or-later**, as it
builds on the shared `dm/host/android/wide_shape.h`. Its game sites (the PhyreEngine projection builder's entry and the camera aspect stores) were found by
disassembly of the game's own `main` here. It lives under `dm/host/android/` so the Mac and iPhone builds do not include it.

**The optional Ys X: Nordics camera aspect (`dm/host/android/ysx_wide.c`, with its gate in `dm/games/0100BAC01E57E000/patches.py`) is GPL-3.0-or-later**, as it
builds on the shared `dm/host/android/wide_shape.h`. Its game site (the perspective camera's aspect store) was found by
disassembly of the game's own `main` here. It lives under `dm/host/android/` so the Mac and iPhone builds do not include it.

**The optional Minecraft Dungeons II view aspect (`dm/host/android/mcd2_wide.c`, with its gate in `dm/games/0100A7C01B792000/patches.py`) is GPL-3.0-or-later**, as it
builds on the shared `dm/host/android/wide_shape.h`. Its game site (the per-view derived data assembly's aspect division) was found by
disassembly of the game's own `main` here. It lives under `dm/host/android/` so the Mac and iPhone builds do not include it.

**The optional Outlast 2 view aspect (`dm/host/android/ol2_wide.c`, with its gates in `dm/games/0100DE70085E8000/patches.py`) is GPL-3.0-or-later**, as it
builds on the shared `dm/host/android/wide_shape.h`. Its game sites (ULocalPlayer::CalcSceneView's rect aspect division and constrained-camera horizontal scale division) were found by
disassembly of the game's own `main` here. It lives under `dm/host/android/` so the Mac and iPhone builds do not include it.

**The optional Mewgenics logical aspect (`dm/host/android/mew_wide.c`, with its gates in `dm/games/04009B802881A000/patches.py`) is GPL-3.0-or-later**, as it
builds on the shared `dm/host/android/wide_shape.h`. Its game sites (the render-size fit's logical aspect divisions in the getter and the resize handler) were found by
disassembly of the game's own `main` here. It lives under `dm/host/android/` so the Mac and iPhone builds do not include it.

**The optional MOUSE P.I. For Hire camera aspect (`dm/host/android/mouse_wide.c`, with its gate in `dm/games/040094B02455C000/patches.py`) is GPL-3.0-or-later**, as it
builds on the shared `dm/host/android/wide_shape.h`. Its game site (the projection builder's aspect division) was found by
disassembly of the game's own `main` here. It lives under `dm/host/android/` so the Mac and iPhone builds do not include it.

**The optional Pokopia world-camera correction is GPL-3.0-or-later.**
[`dm/host/android/pkp_aspect.c`](../dm/host/android/pkp_aspect.c) adapts the camera/FOV handling in
[`runtime/games/pkp/render/pkp_aspect.cpp`](https://github.com/Dittobyte/Recompia/blob/75dae2f2ccdada74e6b8ba12ea7de30560a84221/runtime/games/pkp/render/pkp_aspect.cpp)
from Recompia revision `75dae2f2ccdada74e6b8ba12ea7de30560a84221`, whose file carries `SPDX-License-Identifier: GPL-3.0-or-later`.
The Android adaptation keeps the game's original aspect field and corrects its completed projection. The GPL implementation lives under
`dm/host/android/` so the Mac and iPhone host builds do not include it; the MIT files retain their own license.
