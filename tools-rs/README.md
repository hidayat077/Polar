# `tools-rs` — Polar Rust Tooling Workspace

`tools-rs/` is the incremental Rust workspace for Polar's bring-up, container parsing,
shader splitting, SPIR-V rewriting, Android Vulkan shader preparation, and on-device
packer tooling.

## Migration Status

- **Current stage:** Phases 0–7 complete (`WU-0.1`–`WU-0.3`, `WU-1.1`–`WU-1.5`,
  `WU-2.1`–`WU-2.5`, `WU-3.1`–`WU-3.3`, Phase 4 `libnxpack.so` integration, Phase 5
  `polar-nso-rewrite` `WU-5A`–`WU-5D`, Phase 6 pure-Rust APK cutover `WU-6A`–`WU-6B`,
  and Phase 7 pure-Rust `polar-xlate` shader translator cutover `WU-7.0`–`WU-7.10.2`).
- **Default toolchain:** On Android, [android/ondevice/build.sh](../android/ondevice/build.sh)
  builds pure-Rust `libnxpack.so` from `polar-android-jni`: all 6 packer and shader-pipeline
  tools (`scripts/pack_android.py`, `shader_split.py`, `vk_android_build.py`,
  `shader_layer.py`, `shader_sample.py`, and `shader_seed.py`) execute natively in Rust.
  Unknown tools return `[RED] unknown tool: ...` with exit code `1`. CPython 3.14,
  `python.zip`, `tools.zip`, and the 4 duplicate C accelerators (`libcra.so`,
  `libdmsh_spv.so`, `libueaes.so`, `libpatchnso.so`) have been removed from the APK and
  replaced by lightweight `assets/pack/meta.zip` (`meta/manifest.tsv` and `version.txt`).
  The native FFI libraries still bundled in the APK are `libnxpack.so` (including
  in-memory `polar-xlate`), `libSPIRV-Tools-shared.so`, `libzbicdec.so`,
  `libzstdlegacy.so`, and `libarm32_xlate.so` (plus `bin/dm_pack_cli` for `adb shell`
  testing); `libdmsh_xlate.so` is no longer bundled.
  On desktop PCs, host Python scripts (`dm/tools/`, `dm/gfx/tools/`, `scripts/`) remain
  in the repository for desktop workflows, CI `Linux checks`, and parity tests;
  [shader_fast_rebuild.py](../scripts/shader_fast_rebuild.py) delegates Vulkan shader
  builds to `polar-tool vk-build` when built (with automatic fallback to
  `vk_android_build.py`), and `polar-tool` exposes the full native Linux CLI.
- **Byte-identity & chain stability:** `polar-spv` and `polar-vk-build` reproduce
  Python's Android Vulkan shader library byte-for-byte (verified on the full 10,324-shader
  *Octopath Traveler 0* library, SHA-256
  `f89cce7ee07794c212425efbd970b77ce004fd0e34c0f303b4b19eeae11a7fa9`). `polar-nso-rewrite`
  reproduces Python's Android rewrites byte-for-byte on *Octopath Traveler 0*
  (`main.patched.bin`, `sdk.patched.bin`, and `subsdk0.patched.bin`). Both Python and
  Rust `tools_digest()` hash `RUST_VK_FILES` (`polar-spv/src/**/*.rs`,
  `polar-vk-build/src/**/*.rs`, and `polar-xlate*/src/**/*.rs`) when `tools-rs/` is
  present, or read `dmsh_vk_chain` from `meta/manifest.tsv` when running on Android from
  an unpacked `meta.zip`, keeping caches isolated whenever `DMSH_VK_CHAIN` bumps.
- **Phase 7 (cutover complete — `WU-7.10.2`):** Pure-Rust Maxwell/Ampere-to-SPIR-V
  shader translator stack (`polar-xlate-ir`, `polar-xlate-decoders`, `polar-xlate-emit`,
  `polar-xlate-mesh-gpl` [`GPL-3.0-or-later`, optional `ampere-mesh-gpl` feature],
  `polar-xlate-opt`, `polar-xlate-spv`, and `polar-xlate`) is the default backend in
  `polar-vk-build` (`DMSH_VK_XLATE_BACKEND=rust` default | `shadow` | `csharp`).
  `libdmsh_xlate.so` and `.NET 10 SDK` have been removed from Android APK builds;
  `dm/third_party/ryujinx/` and `dm/gfx/tools/dmsh_xlate/` remain in-repo for macOS/iOS
  shader builds. Verified across Layer B (707/707), Layer C (7 full games / 66,652
  shaders), and physical Snapdragon 870 testing (*Octopath Traveler 0* + *The Witcher 3:
  Wild Hunt*).
- **Pipeline optimizations (O1–O4, chain unchanged at `6192da237ead`):** Adaptive parallel
  `shader-split` workers (`pipeline.rs`, `PackService.java`), `hard_link`/`copy_file_range`
  staging in `polar-nso-rewrite/src/pack_android/assets.rs`, opt-in sharded `DMVKSHD1`
  result storage (`DMSH_VK_RESULT_SHARDS=1` in full Prepare; failed shaders stay `<key>.r`
  for `ShaderResults.dropFailed()`, `layer.rs` forces `0`), single-parse `polar-spv` with
  `FxHash` and reusable dense scratch tables, compacted `IrNodeSlot` (`SmallInlineVec`,
  boxed rare metadata, lazy `PhiNodeData` dedup), capped per-thread `XlateScratch` reuse
  across shaders, and `FxHash` lookup-only tables in `polar-xlate-{opt,spv}` (all output
  and declaration `BTreeMap`s preserved). On Linux `dev-bench` (2-core / 8 GB),
  *Octopath Traveler 0* (10,324 shaders) `xlate-diff --profile` dropped from `54.30 s` to
  `41.22 s` (`-24.1%`, Peak RSS `76.6 MiB`), Layer B (707 shaders) from `11.91 s` to
  `8.69 s` (`-27.1%`, Peak RSS `51.4 MiB`), and full `polar-tool vk-build` `xlate`
  thread-sum from `386.79 s` (pre-O2) to `239.45 s` (`-38.1%`, byte-identical
  `dmsh_vk.lib`). Verified on Snapdragon 870 (`RMX3371`, `versionCode=629` / `732e177`,
  *Hogwarts Legacy* 65,047 shaders with same-PID Pause/Resume at 26,880): full Prepare
  dropped from `11 min 30 s` (`v620`) to `~8 min 34 s` (`-25.5%`: `rewrite 23.5 s`,
  `split 92.5 s`, `shaders 337.9 s`, `pack 30.0 s`, `sync_r 0.20 s`, `read_r 4.68 s`,
  0 `cut short`, `983,158,547 B` library SHA-256 `bdd1dd55...`; post-resume `VmHWM`
  `1,962 MB`, safe on 8 GB RAM).

## Workspace Layout

```text
tools-rs/
├── Cargo.toml                  # Workspace root, shared lints, and Cargo profiles
├── Cargo.lock                  # Committed lockfile for deterministic CI builds
├── rustfmt.toml                # Formatting configuration
├── clippy.toml                 # Allows unwrap/expect only inside #[cfg(test)]
├── crates/
│   ├── polar-core/             # Core primitives (EnvOverlay, LogSink, CancelToken) + Phase 1 parsers (NACP/CNMT/NSP, NUP/nup-meta, RomFS/romfs-image/pack-dump, NSO/nso-syms, game/settings/profile-guess/issue-digest)
│   ├── polar-containers/       # Phase 2 container parsers (CRA, CPK, Forge, Frostbite, Kit, LSPK, Smash ARC, TTDat, UnityFS, VFS3, UEPak/IoStore + AES-256 ECB + Oodle bridge)
│   ├── polar-shader-split/     # Phase 2 shader splitter (`skey`, scanner, `nro_collect`, bounded parallel pipeline, resumable scan cache, targeted/selected split)
│   ├── polar-spv/              # Phase 3 SPIR-V IR, single-pass `SPV_NEED_*` prepass, reusable `SpvScratch`, fast 2-pass structural verifier (`verify_fast`), and full Android Vulkan rewrite passes
│   ├── polar-vk-build/         # Phase 3 Android Vulkan library builder (`vk_android_build`, `vk_android_delta`, `dmsh_chain`, `xlate_tree`, `tool_lock`, in-memory `polar-xlate` default + optional legacy `libdmsh_xlate.so` FFI & `libSPIRV-Tools-shared.so`, `DMSH_VK_VALIDATE=full|fast|off`, `shader_layer`, `shader_sample`, `shader_seed`, `library_caps`, `test_ondevice_shaders`)
│   ├── polar-nso-rewrite/      # AArch64/ARM32 NSO/NRO rewriter (`patch_nso`, `accel`, `capstone`, `code`, `asm`, `fnmap`, `match_ir`, `jump_solver`, `exefs_patch`, `loader_census`, `sdk_patches`, `fps_target`, `engine`, `scene_res`, `nvn_slots_got`, `arm32`, `game_patches`, `pack_android`)
│   ├── polar-xlate-ir/         # Phase 7 dense arena IR, CFG/SSA handles, structured AST, GPU accessor, and shader headers
│   ├── polar-xlate-decoders/   # Phase 7 Maxwell & Ampere SM86 instruction decoders and CFG walkers
│   ├── polar-xlate-emit/       # Phase 7 Maxwell & Ampere (MIT) instruction emitters and `EmitterContext`
│   ├── polar-xlate-mesh-gpl/   # Phase 7 [GPL-3.0-or-later] isolated NVN2 Ampere task/mesh stage-memory lowering (feature-gated)
│   ├── polar-xlate-opt/        # Phase 7 SSA construction, resource manager, optimizations, transforms, structuring, and AST optimizer
│   ├── polar-xlate-spv/        # Phase 7 SPIR-V module builder, declarations, instruction/mesh emission, and job orchestrator
│   ├── polar-xlate/            # Phase 7 thin public facade (`translate_job`, `XlateBackend`, optional `ampere-mesh-gpl` feature)
│   ├── polar-cli/              # `polar-tool` Linux CLI binary exposing all subcommands
│   └── polar-android-jni/      # Pure-Rust drop-in `libnxpack.so` (JNI + `dm_pack_*` C-ABI, `pin_fast_cores()`, native dispatch for all 6 packer tools, `CancelToken`)
└── tests/
    └── parity/                 # Rust-vs-Python parity test suite (`parity_smoke`, `parity_phase1`, `parity_containers`, `parity_shader_split*`, `parity_spv`, `parity_vk_build`, `parity_vk_tools`, `parity_jni_router`, `parity_nso_rewrite_*`, `parity_game_patches`, `parity_pack_android`)
```

## `polar-tool` Subcommands

| Group | Subcommands |
|---|---|
| Bring-up & dump inspection (Phase 1) | `nacp`, `cnmt`, `nsp`, `nup`, `nup-meta`, `romfs-image`, `pack-dump`, `nso`, `game`, `settings`, `profile-guess`, `issue-digest` |
| Container & shader extraction (Phase 2) | `uepak`, `shader-split`, `nro-collect` |
| SPIR-V & Vulkan shader libraries (Phase 3) | `spv-pass`, `vk-build`, `shader-layer`, `shader-sample`, `shader-seed`, `library-caps`, `test-ondevice-shaders`, `xlate-tree`, `xlate-diff`, `dmsh-chain` |
| Code rewriter & Android packer (Phase 5) | `pack-android`, `patch-nso`, `game-patches`, `nvn-slots-got`, `arm32-asm`, `arm32-thumb`, `engine-scan`, `scene-res`, `loader-census`, `nso-code`, `nso-match`, `exefs-patch` |
| Diagnostics (Phase 0) | `--version`, `help`, `check-env`, `smoke-echo` |

## Cargo Profiles & Safety Guardrails

| Profile | Intended Use | Key Settings |
|---|---|---|
| `dev` | Local edit/test loop (8 GB RAM safe) | `debug = "line-tables-only"`, `incremental = true`, `lto = false` |
| `dev-bench` | Local non-LTO benchmarking | `inherits = "release"`, `lto = false`, `codegen-units = 16`, `strip = "debuginfo"` |
| `release-ci` | CI release & Android `arm64-v8a` builds | `inherits = "release"`, `lto = "thin"`, `codegen-units = 1`, `panic = "unwind"`, `strip = "symbols"` |

Why `panic = "unwind"` in `release-ci`? Every `extern "system"` / `extern "C"` entrypoint
in `polar-android-jni` (`init0`, `run0`, `interrupt0`, `dm_pack_init`, `dm_pack_run`,
`dm_pack_interrupt`) is wrapped in `std::panic::catch_unwind`. If an unexpected panic
occurs inside the `:pack` process, it is caught at the FFI boundary, logged as
`[RED] internal panic: <payload>`, and returned cleanly as exit code `1` without
unwinding across FFI or crashing `:pack` silently.

All non-test code enforces `#![deny(clippy::unwrap_used, clippy::expect_used, unsafe_op_in_unsafe_fn)]`.

## Local Build & Verification (8 GB RAM Safe)

Always cap parallelism with `CARGO_BUILD_JOBS=2` on constrained dev machines and avoid
running `release-ci` (LTO) locally:

```bash
CARGO_BUILD_JOBS=2 cargo fmt --manifest-path tools-rs/Cargo.toml --check
CARGO_BUILD_JOBS=2 cargo clippy --manifest-path tools-rs/Cargo.toml --workspace --all-targets -- -D warnings
CARGO_BUILD_JOBS=2 cargo test --manifest-path tools-rs/Cargo.toml --workspace
```

If `lld` is installed locally, you can reduce local link memory usage via your shell
environment without editing tracked Cargo config:

```bash
RUSTFLAGS="-C link-arg=-fuse-ld=lld" CARGO_BUILD_JOBS=2 cargo test --manifest-path tools-rs/Cargo.toml --workspace
```

## Parity Testing & CI

- The parity harness (`tools-rs/tests/parity/`) runs Python reference commands and
  `polar-tool` in separate temporary directories (`tempfile::TempDir`, never writing
  into the repository) and compares exit codes, protocol lines (`[RED] `, `progress`,
  `stage:`), and SHA-256 digests of all output files.
- Linux CI ([android-linux-ci.yml](../.github/workflows/android-linux-ci.yml)) runs
  `fmt`, `clippy`, `test`, parity tests, and cross-compiles `polar-android-jni` for
  `aarch64-linux-android` with 16 KB ELF page alignment (`-Wl,-z,max-page-size=16384`),
  `SONAME=libnxpack.so`, and 6-symbol JNI + C-ABI export verification.
- Experimental APK builds ([build-apk-experiment.yml](../.github/workflows/build-apk-experiment.yml))
  stage pure-Rust `libnxpack.so` via [android/ondevice/build.sh](../android/ondevice/build.sh)
  (`android/ondevice/build.sh <work dir> nxpack` rebuilds only `libnxpack.so` and
  `dm_pack_cli` into an existing stage), verify its ELF alignment and 6 exported symbols,
  and confirm that legacy CPython/`python.zip`/`tools.zip`/`libdmsh_xlate.so`/duplicate C `.so` artifacts are
  absent while `assets/pack/meta.zip` (`meta/manifest.tsv`) and `version.txt` are packaged.
- See [AGENTS.md](../AGENTS.md) and [CONTRIBUTING.md](../CONTRIBUTING.md) for general
  Polar repository rules.
