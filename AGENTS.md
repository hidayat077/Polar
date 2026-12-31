# AGENTS.md

## Scope & Architecture

Polar is an independent Android compatibility layer (built on Banana Native and nxnative) for running Switch 2 and Switch 1 (`0100...`) titles natively on Android.

Graphics translation operates through two distinct paths:
- **NVN to Vulkan:** Standard path using the Android Vulkan backend and precompiled/sharded shader libraries.
- **Guest Vulkan pass-through:** Direct pass-through via `dm/gfx/vk_android/vka_guest.c`, enabled with `guest_vulkan` in `game.tsv` (used by Vulkan/SDL_GPU titles). These titles do not use the NVN shader library—do not misclassify them as NVN.

**Development & Target Environment:**
- Primary development happens on **Linux**, with CI handling Linux unit tests (`android-linux-ci.yml`), legacy macOS host tests (`tests.yml`), and APK builds.
- Active on-device testing targets **8 GB RAM / Snapdragon 870 (Adreno 650) / Android 14** using both Turnip and the system Vulkan driver. Do not assume 16 GB flagship headroom; all memory, heap, buffer, and cache changes must stay safe within 8 GB RAM limits.

## Where to Start

Read the relevant guide before modifying a subsystem:

| Area | Document | When to Read |
|---|---|---|
| Core Vulkan & cache architecture | [ARCHITECTURE_NOTES.md](ARCHITECTURE_NOTES.md) | Sharded GPL cache, mini-shards, Boot #1 SPIR-V retype inference (`DM_VK_BOOT_PRECOMPILE_RETYPE`). |
| Per-title status & profiles | [dm/games/README.md#games](dm/games/README.md#games) | Checking supported titles, build IDs, or per-title notes. Never hardcode a count of titles here or in docs. |
| Android shader pipeline | [android/SHADERS.md#versions](android/SHADERS.md#versions) | Modifying shader tools, chains, or Android shader libraries. |
| Rust tooling & on-device packer | [tools-rs/README.md](tools-rs/README.md) | Linux bring-up/shader CLI (`polar-tool`: `nup`, `profile-guess`, `shader-split`, `vk-build`, `patch-nso`, `pack-android`), `polar-nso-rewrite`, `polar-spv`, `polar-vk-build`, or `libnxpack.so`. |
| Android graphics debugging | [docs/agents/05-debugging.md#on-device-diagnostics-android](docs/agents/05-debugging.md#on-device-diagnostics-android), [android/TESTING.md#live-control](android/TESTING.md#live-control) | Diagnosing visual bugs without long A/B testing (`framedump`, `glitch_watch`, `nxbisect.py`, `DM_VK_AUDIT`, `DM_VK_SAFE_RENDER`, `spv_inspect.py`, `nxreplay --diff-pools`). |
| Launcher UI & localization | [android/GUI.md](android/GUI.md) | Editing Android UI, layouts, RTL support, or strings (`ui_strings.py --check`, `i18n_xml.py`). |
| `.nup` inspection | [android/NUP.md](android/NUP.md) | Inspecting `.nup` archives in-place without unpacking (`polar-tool nup` on Linux; `dm/tools/nup.py` Python fallback). |
| Runtime game patches | [docs/agents/game-patches.md](docs/agents/game-patches.md) | Adding or updating patches in `dm/host/loader.c` or `patches.py` (regenerate docs via `docs_patches.py`). |
| External contributions | [CONTRIBUTING.md](CONTRIBUTING.md), [docs/agents/07-pr-review.md](docs/agents/07-pr-review.md) | Reviewing or preparing external pull requests. |

## Engineering Rules

- **Fix root causes, not symptoms:** Avoid brittle workarounds. Any title-specific workaround or patch must be strictly **build-ID gated** so it cannot silently affect other builds or titles.
- **Respect 8 GB RAM & Adreno 650 constraints:** Watch virtual memory, descriptor pool sizes, shader cache growth, and staging allocations. Test or reason carefully about both Turnip and stock Adreno driver quirks.
- **Keep `DM_*` switches synchronized:** `android/app/build.gradle` bakes `docs/env_switches.tsv` into `BuildConfig.NX_ENV_SWITCHES`, and the launcher flags unregistered switches with `[RED]`. Whenever you add or rename a `DM_*` environment variable, update `docs/env_switches.tsv` and run `dm/tools/env_switches.py`.
- **Keep the repo clean:** Place small scratch files in `/tmp` and large dumps, extracts, or corpora on disk outside the repository (avoid filling RAM-backed `tmpfs`). Never commit game assets, keys, dumps, or build artifacts.
- **Targeted search & reads:** Prefer `rg` over `grep` (use `grep` in portable CI scripts). Locate symbols first and read only relevant line ranges—never dump multi-thousand-line files or unrelated docs into context.
- **Verify local code, not upstream memory:** Always inspect actual local files (including `nxnative:` markers, headers, and tests) before editing or porting; never assume upstream behavior.
- **Minimal, clean diffs:** Keep edits strictly within task scope—do not reformat unrelated code or touch pre-existing warnings outside the task. Run `git status --short` and `git diff --check` before finishing.
- **Adding a new title:** On Linux, prefer the fast Rust CLI `polar-tool` (`tools-rs/target/dev-bench/polar-tool`, built with `CARGO_BUILD_JOBS=2 CARGO_PROFILE_DEV_DEBUG=0 cargo build --manifest-path tools-rs/Cargo.toml --profile dev-bench --bin polar-tool`) for `.nup` inspection, survey, and shader split (`nup`, `nacp`, `nso`, `profile-guess`, `shader-split`, `vk-build`, `pack-android`; `insn_census.py` and standalone `nso_syms.py` remain Python-only). Always pass `DM_SPLIT_FILES=dm/games/<ID>/shader_files.tsv` on the first full `shader-split` and verify `DM_SPLIT_TARGETED=1` matches byte for byte ([docs/agents/04-graphics.md](docs/agents/04-graphics.md#1-find-every-shader-container)) so on-device Prepare does not fall back to a full scan. Python scripts (`dm/tools/nup.py`, `shader_split.py`) remain for macOS/parity workflows. When registering a new title ID, keep all of the following in sync:
  1. `dm/games/README.md`
  2. `readiness.tsv`
  3. `android/app/gradle.properties` (`nxGames`)
  4. `.github/workflows/build-apk.yml` and `.github/workflows/build-apk-experiment.yml`
  5. Player-facing README entries (if applicable)

## Shaders, Builds & Verification

- **Android-first shader workflow:** Android work does **not** require building or testing macOS/iOS Metal libraries (`dmsh_build.py`). On Linux, prefer `polar-tool vk-build` or `scripts/shader_fast_rebuild.py` (delegates to `polar-tool vk-build` when built; falls back to `vk_android_build.py`).
- **Verify on-device shader prep on Linux:** Before pushing shader or split fixes, run `polar-tool test-ondevice-shaders --game <ID> <android-shaders>` (or `python3 scripts/test_ondevice_shaders.py --game <ID> <android-shaders>`; default `audit`, `<1s`, checks `DMSH_VK_REQUIRE_ALL=1` against `vk_delta.tsv`, `pkg/*.bin` headers, and `shader_map.tsv` parity); use `--mode smoke` or `--mode aot-check` after C#/translator changes ([android/SHADERS.md#on-device-simulation](android/SHADERS.md#on-device-simulation)). `pack_android.py` also warns if `_vk_build.json` holds unexcused failures.
- **Shader chain source of truth:** Do not rely on hardcoded file lists. Check `dmsh_chain.py`, `vk_android_build.py --digest`, and `android/SHADERS.md#versions` for the current chain inputs.
- **Chain headers (Direct work vs. External PRs):**
  - *Direct repo work (maintainer/agent):* After modifying shader chain tools, regenerate and commit the updated chain header (`vk_android_build.py --header` / `dmsh_chain.py --header`).
  - *External PRs:* Source changes only—do not include `dmsh_chain.lock` or generated chain headers (see `CONTRIBUTING.md` and `docs/agents/07-pr-review.md`).
- **Linux & CI verification:**
  - **Iterate narrowly, verify once:** During iteration, run scoped checks (`cargo check/test -p <crate>`, single `unittest` file, `clang -fsyntax-only` on edited C/C++ files) with `CARGO_BUILD_JOBS=2 CARGO_PROFILE_DEV_DEBUG=0` (no local LTO or local APK builds). Before committing, run full checks once for touched areas only: `CARGO_BUILD_JOBS=2 CARGO_PROFILE_DEV_DEBUG=0 cargo {fmt --check,clippy --workspace --all-targets -- -D warnings,test --workspace}` on `tools-rs/Cargo.toml`, relevant `dm/tools/tests` (especially `test_docs.py` and `test_android_*.py`), and `python3 dm/tools/ui_strings.py --check` for UI/strings; skip untouched test suites.
  - On-device `:pack` uses pure-Rust `libnxpack.so` (`tools-rs/crates/polar-android-jni`, built by `android/ondevice/build.sh`, 16 KB ELF aligned) with `assets/pack/meta.zip` (`meta/manifest.tsv`, `version.txt`): all 6 packer tools (`pack_android.py`, `shader_split.py`, `vk_android_build.py`, `shader_layer.py`, `shader_sample.py`, `shader_seed.py`) and the default `polar-xlate` shader translator run natively in Rust with no CPython, `python.zip`, `tools.zip`, `libdmsh_xlate.so`, or duplicate C accelerators in the APK. Host Python scripts and `dm/gfx/tools/dmsh_xlate/` remain in-repo for desktop/Apple workflows, CI `Linux checks`, and parity tests.
  - Linux Android unit tests, Rust checks, and doc checks run in CI via `.github/workflows/android-linux-ci.yml`; legacy macOS-dependent host C tests remain in `.github/workflows/tests.yml`.
  - APK builds run in CI via `.github/workflows/build-apk.yml` or `.github/workflows/build-apk-experiment.yml`.
- **Package IDs:** Never modify or target the legacy play app (`dev.nxnative.android.play`) or release signing configs for `dev.polar.android` unless explicitly requested.
- **Explicit verification status:** If you did not run a local APK build or test on a physical Android device, explicitly note **"unverified on device / CI build pending"** in your summary and commit notes.

## Docs & Git Hygiene

- Keep `AGENTS.md` concise (strictly under 1,500 words to satisfy `dm/tools/tests/test_docs.py`).
- Never state a numeric or written count of supported titles; always point to `dm/games/README.md#games`.
- Verify all relative Markdown links and `#anchors` exist by running `test_docs.py` after documentation edits.
- Keep commits focused, descriptive, and free of upstream-only publishing assumptions.
- Keep final reports concise: list only changed files, exact verification commands with pass/fail counts, and any open risks.
