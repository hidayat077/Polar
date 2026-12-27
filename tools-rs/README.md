# `tools-rs` — Polar Rust Tooling Workspace

`tools-rs/` is the incremental Rust workspace for Polar's bring-up, shader preparation,
and Android on-device packer tooling.

## Migration Status

- **Current stage:** Phase 1 complete (`WU-0.1`–`WU-0.3`, `WU-1.1`–`WU-1.5`).
- **Default toolchain:** Existing Python tooling (`dm/tools/`, `dm/gfx/tools/`,
  `scripts/`) and the C/CPython `:pack` runner ([dm_pack.c](../android/ondevice/dm_pack.c))
  remain the active default until parity-verified cutover in later phases.
- **Deferred crates:** `polar-nso-rewrite` (and `capstone` / `capstone-sys`) are
  intentionally omitted from `[workspace].members` during Phases 0–4 to keep local
  builds lightweight on 8 GB RAM machines.

## Workspace Layout

```text
tools-rs/
├── Cargo.toml                  # Workspace root, shared lints, and Cargo profiles
├── Cargo.lock                  # Committed lockfile for deterministic CI builds
├── rustfmt.toml                # Formatting configuration
├── clippy.toml                 # Allows unwrap/expect only inside #[cfg(test)]
├── crates/
│   ├── polar-core/             # Core primitives + Phase 1 parsers (NACP/CNMT/NSP, NUP/nup-meta, RomFS/romfs-image/pack-dump, NSO/nso-syms, game/settings/profile-guess/issue-digest)
│   ├── polar-cli/              # `polar-tool` Linux CLI binary
│   └── polar-android-jni/      # `libnxpack.so` JNI skeleton + pin_fast_cores()
└── tests/
    └── parity/                 # Rust-vs-Python parity test harness (`polar-parity`)
```

## Cargo Profiles & Safety Guardrails

| Profile | Intended Use | Key Settings |
|---|---|---|
| `dev` | Local edit/test loop (8 GB RAM safe) | `debug = "line-tables-only"`, `incremental = true`, `lto = false` |
| `dev-bench` | Local non-LTO benchmarking | `inherits = "release"`, `lto = false`, `codegen-units = 16`, `strip = "debuginfo"` |
| `release-ci` | CI release & Android `arm64-v8a` builds | `inherits = "release"`, `lto = "thin"`, `codegen-units = 1`, `panic = "unwind"`, `strip = "symbols"` |

Why `panic = "unwind"` in `release-ci`? Every `extern "system"` JNI entrypoint in
`polar-android-jni` (`init0`, `run0`, `interrupt0`) is wrapped in
`std::panic::catch_unwind`. If an unexpected panic occurs inside the `:pack` process,
it is caught at the FFI boundary, logged as `[RED] internal panic: <payload>`, and
returned cleanly as exit code `1` without unwinding across FFI or crashing `:pack`
silently.

All non-test code enforces `#![deny(clippy::unwrap_used, clippy::expect_used, unsafe_op_in_unsafe_fn)]`.

## Local Build & Verification (8 GB RAM Safe)

Always cap parallelism with `CARGO_BUILD_JOBS=2` on constrained dev machines and avoid
running `release-ci` (LTO) locally:

```bash
CARGO_BUILD_JOBS=2 cargo fmt --manifest-path tools-rs/Cargo.toml --check
CARGO_BUILD_JOBS=2 cargo clippy --manifest-path tools-rs/Cargo.toml --workspace --all-targets -- -D warnings
CARGO_BUILD_JOBS=2 cargo test --manifest-path tools-rs/Cargo.toml --workspace
CARGO_BUILD_JOBS=2 cargo test --manifest-path tools-rs/Cargo.toml --test parity_smoke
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
  `aarch64-linux-android` with 16 KB ELF page alignment (`-Wl,-z,max-page-size=16384`)
  and `SONAME=libnxpack.so` verification.
- See [AGENTS.md](../AGENTS.md) and [CONTRIBUTING.md](../CONTRIBUTING.md) for general
  Polar repository rules.
