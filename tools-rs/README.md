# `tools-rs` — Polar Rust Tooling Workspace

`tools-rs/` is the incremental Rust workspace for Polar's bring-up, container parsing,
shader splitting, SPIR-V rewriting, Android Vulkan shader preparation, and on-device
packer tooling.

## Migration Status

- **Current stage:** Phases 0–5 complete (`WU-0.1`–`WU-0.3`, `WU-1.1`–`WU-1.5`,
  `WU-2.1`–`WU-2.5`, `WU-3.1`–`WU-3.3`, Phase 4 hybrid `libnxpack.so`, and Phase 5
  `polar-nso-rewrite` `WU-5A`–`WU-5D`: core rewriter, SDK/engine detectors, ARM32/Thumb
  AOT helpers, full game-patch registry, `pack_android` orchestrator, native
  `libnxpack.so` routing for `scripts/pack_android.py`, and `capstone-sys` arm64
  cross-compilation).
- **Default toolchain:** On Android, [android/ondevice/build.sh](../android/ondevice/build.sh)
  now builds `libnxpack.so` from `polar-android-jni`: `shader_split.py`,
  `vk_android_build.py`, `shader_layer.py`, `shader_sample.py`, `shader_seed.py`, and
  `pack_android.py` execute natively in Rust without loading CPython, while the lazy
  `dlopen("libpython3.14.so")` fallback remains wired until Phase 6 cutover (alongside
  `python.zip` and `tools.zip`) for any unported script. On desktop PCs,
  [shader_fast_rebuild.py](../scripts/shader_fast_rebuild.py) delegates Vulkan shader
  builds to `polar-tool vk-build` when built, with automatic fallback to
  `vk_android_build.py`, and `polar-tool pack-android` / `polar-tool patch-nso` expose
  the Rust rewriter and packer directly.
- **Byte-identity & chain stability:** `polar-spv` and `polar-vk-build` reproduce
  Python's Android Vulkan shader library byte-for-byte (verified on the full 10,324-shader
  *Octopath Traveler 0* library, SHA-256
  `f89cce7ee07794c212425efbd970b77ce004fd0e34c0f303b4b19eeae11a7fa9`). `polar-nso-rewrite`
  reproduces Python's Android rewrites byte-for-byte on *Octopath Traveler 0*
  (`main.patched.bin`, `sdk.patched.bin`, and `subsdk0.patched.bin`). Both Python and
  Rust `tools_digest()` hash `RUST_VK_FILES` (`polar-spv/src/**/*.rs` and
  `polar-vk-build/src/**/*.rs`) when `tools-rs/` is present and map to `DMSH_VK_CHAIN`
  via [vk_android_same.tsv](../dm/gfx/tools/vk_android_same.tsv) so player shader
  libraries remain valid without forcing rebuilds.
- **Pending cutover:** Phase 6 removes CPython 3.14, `python.zip`, `tools.zip`, and
  legacy C accelerator `.so` libraries after on-device verification.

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
│   ├── polar-spv/              # Phase 3 SPIR-V IR, single-pass `SPV_NEED_*` prepass, reusable `SpvScratch`, and full Android Vulkan rewrite passes
│   ├── polar-vk-build/         # Phase 3 Android Vulkan library builder (`vk_android_build`, `vk_android_delta`, `dmsh_chain`, `xlate_tree`, `tool_lock`, FFI to `libdmsh_xlate.so` & `libSPIRV-Tools-shared.so`, `shader_layer`, `shader_sample`, `shader_seed`, `library_caps`, `test_ondevice_shaders`)
│   ├── polar-nso-rewrite/      # Phase 5 AArch64/ARM32 NSO/NRO rewriter (`patch_nso`, `accel`, `capstone`, `code`, `asm`, `fnmap`, `match_ir`, `jump_solver`, `exefs_patch`, `loader_census`, `sdk_patches`, `fps_target`, `engine`, `scene_res`, `nvn_slots_got`, `arm32`, `game_patches`, `pack_android`)
│   ├── polar-cli/              # `polar-tool` Linux CLI binary exposing all Phase 0–5 subcommands
│   └── polar-android-jni/      # Phase 4/5 drop-in `libnxpack.so` router (JNI + `dm_pack_*` C-ABI, `pin_fast_cores()`, native Rust shader tools + `pack_android` + lazy `libpython3.14.so` fallback, dual-path interrupt)
└── tests/
    └── parity/                 # Rust-vs-Python parity test suite (`parity_smoke`, `parity_phase1`, `parity_containers`, `parity_shader_split*`, `parity_spv`, `parity_vk_build`, `parity_vk_tools`, `parity_jni_router`, `parity_nso_rewrite_*`, `parity_game_patches`, `parity_pack_android`)
```

## `polar-tool` Subcommands

| Group | Subcommands |
|---|---|
| Bring-up & dump inspection (Phase 1) | `nacp`, `cnmt`, `nsp`, `nup`, `nup-meta`, `romfs-image`, `pack-dump`, `nso`, `game`, `settings`, `profile-guess`, `issue-digest` |
| Container & shader extraction (Phase 2) | `uepak`, `shader-split`, `nro-collect` |
| SPIR-V & Vulkan shader libraries (Phase 3) | `spv-pass`, `vk-build`, `shader-layer`, `shader-sample`, `shader-seed`, `library-caps`, `test-ondevice-shaders`, `xlate-tree`, `dmsh-chain` |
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
  stage the Phase 4 hybrid `libnxpack.so` via [android/ondevice/build.sh](../android/ondevice/build.sh)
  (`android/ondevice/build.sh <work dir> nxpack` rebuilds only `libnxpack.so` and
  `dm_pack_cli` into an existing stage) and verify its ELF alignment and exports before
  packaging the APK.
- See [AGENTS.md](../AGENTS.md) and [CONTRIBUTING.md](../CONTRIBUTING.md) for general
  Polar repository rules.
