#!/usr/bin/env bash
# Builds the on-device packer's pure-Rust native stage (android/ONDEVICE.md) on Linux or macOS,
# producing the stage the APK takes (build.gradle -PnxPackStage=<work dir>/stage):
#   nxpack: libnxpack.so (tools-rs/crates/polar-android-jni: pure-Rust packer and shader-pipeline
#           library with statically linked Capstone 5) and bin/dm_pack_cli (dm_pack_cli.c)
#   zbic:   libzbicdec.so (dm/third_party/zstd-zbic) and libzstdlegacy.so (zstd 0.4 legacy decoder)
#   tools:  the translator (dm/gfx/tools/dmsh_xlate_android/build.sh lib: libdmsh_xlate.so, NativeAOT, .NET 10 SDK),
#           SPIRV-Tools' validator (build_spirv_tools.sh: libSPIRV-Tools-shared.so), and libarm32_xlate.so
#           (dm/tools/arm32_xlate.c), which polar-vk-build and polar-nso-rewrite load through FFI on the phone.
# Usage: build.sh <work dir> [all|nxpack|zbic|tools]   (default all; intermediate files go into the work dir)
# → <work dir>/stage/
#     lib/libnxpack.so, libzbicdec.so, libzstdlegacy.so, libdmsh_xlate.so, libarm32_xlate.so, libSPIRV-Tools-shared.so   the app's jniLibs (arm64-v8a)
#     bin/dm_pack_cli                                                                                                   the adb shell test runner (dm_pack_cli.c)
set -euo pipefail
shopt -s nullglob

W="${1:?usage: build.sh <work dir> [all|nxpack|zbic|tools]}"
WHAT="${2:-all}"
HERE="$(cd "$(dirname "$0")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"
mkdir -p "$W"
W="$(cd "$W" && pwd)"

case "$WHAT" in
  all|nxpack|zbic|tools) ;;
  *) echo "[RED] unknown target '$WHAT' (expected all, nxpack, zbic, or tools)"; exit 1 ;;
esac

if [ -n "${ANDROID_NDK_HOME:-}" ]; then
  NDK="$ANDROID_NDK_HOME"
else
  NDK="$({ ls -d "${ANDROID_HOME:-$HOME/Android/Sdk}"/ndk/* "$HOME"/Library/Android/sdk/ndk/* 2>/dev/null || true; } | sort -V | tail -1)"
fi
[ -n "$NDK" ] && [ -d "$NDK/toolchains/llvm/prebuilt" ] || { echo "[RED] no Android NDK (set ANDROID_NDK_HOME)"; exit 1; }
BIN="$(ls -d "$NDK"/toolchains/llvm/prebuilt/*/bin | head -1)"
CC=("$BIN/clang" --target=aarch64-linux-android31)
S="$W/stage"

build_nxpack() {
  command -v cargo >/dev/null 2>&1 || { echo "[RED] cargo is required to build libnxpack.so (install Rust with target aarch64-linux-android)"; exit 1; }
  local cargo_target="${CARGO_TARGET_DIR:-$REPO/tools-rs/target}"
  local rust_so="$cargo_target/aarch64-linux-android/release-ci/libnxpack.so"
  CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$BIN/aarch64-linux-android31-clang" \
  CC_aarch64_linux_android="$BIN/aarch64-linux-android31-clang" \
  AR_aarch64_linux_android="$BIN/llvm-ar" \
  RANLIB_aarch64_linux_android="$BIN/llvm-ranlib" \
  CFLAGS_aarch64_linux_android="-fPIC -D__ANDROID_API__=31" \
  RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-soname,libnxpack.so" \
    cargo build --manifest-path "$REPO/tools-rs/Cargo.toml" -p polar-android-jni \
      --target aarch64-linux-android --profile release-ci
  cp "$rust_so" "$S/lib/libnxpack.so"
  # Verify 16 KB ELF page alignment, SONAME, and exported JNI + C-ABI symbols.
  "$BIN/llvm-readelf" -l "$S/lib/libnxpack.so" | awk '/^[[:space:]]*LOAD[[:space:]]/{ if ($NF != "0x4000") { print "[RED] libnxpack.so BAD LOAD ALIGN:", $0 > "/dev/stderr"; bad=1 } count++ } END { if (count == 0 || bad) exit 1 }'
  "$BIN/llvm-readelf" -d "$S/lib/libnxpack.so" | grep -F '(SONAME)' | grep -Fq '[libnxpack.so]' || { echo "[RED] libnxpack.so missing SONAME"; exit 1; }
  local syms sym
  syms="$("$BIN/llvm-nm" -D --defined-only "$S/lib/libnxpack.so")"
  for sym in \
    Java_dev_nxnative_android_PackNative_init0 \
    Java_dev_nxnative_android_PackNative_run0 \
    Java_dev_nxnative_android_PackNative_interrupt0 \
    dm_pack_init \
    dm_pack_run \
    dm_pack_interrupt; do
    echo "$syms" | grep -Eq "[[:space:]]${sym}$" || { echo "[RED] libnxpack.so missing symbol $sym"; exit 1; }
  done
  "${CC[@]}" -O2 -Wall -o "$S/bin/dm_pack_cli" "$HERE/dm_pack_cli.c" -L"$S/lib" -lnxpack -Wl,-rpath,'$ORIGIN/../lib'
}

if [[ "$WHAT" == all ]]; then
  rm -rf "$S"
  mkdir -p "$S/lib" "$S/bin"
  build_nxpack
elif [[ "$WHAT" == nxpack ]]; then
  mkdir -p "$S/lib" "$S/bin"
  build_nxpack
fi

if [[ "$WHAT" == all || "$WHAT" == zbic ]]; then
  [ -d "$S/lib" ] || { echo "[RED] $S has no lib/: run build.sh $W all first"; exit 1; }
  # libzbicdec.so (dm/third_party/zstd-zbic: zstd 1.5.7 decoder with ZBIC entropy reader for system 22.0.0+ modules)
  sh "$HERE/../../dm/third_party/zstd-zbic/build.sh" "$S/lib/libzbicdec.so" "${CC[@]}" -Wall
  "$BIN/llvm-strip" --strip-debug "$S/lib/libzbicdec.so"
  if grep -qaF "$HOME" "$S/lib/libzbicdec.so"; then echo "[RED] $S/lib/libzbicdec.so names this machine's home folder"; exit 1; fi
  # libzstdlegacy.so (dm/third_party/zstd-zbic build_legacy.sh: zstd 0.4 decoder for pre-standard frames)
  sh "$HERE/../../dm/third_party/zstd-zbic/build_legacy.sh" "$S/lib/libzstdlegacy.so" "${CC[@]}" -Wall
  "$BIN/llvm-strip" --strip-debug "$S/lib/libzstdlegacy.so"
  if grep -qaF "$HOME" "$S/lib/libzstdlegacy.so"; then echo "[RED] $S/lib/libzstdlegacy.so names this machine's home folder"; exit 1; fi
fi

if [[ "$WHAT" == all || "$WHAT" == tools ]]; then
  [ -d "$S/lib" ] || { echo "[RED] $S has no lib/: run build.sh $W all first"; exit 1; }
  G="$HERE/../../dm/gfx/tools/dmsh_xlate_android"
  zsh "$G/build.sh" "$W/xlate" lib > "$W/xlate.log" 2>&1 || { tail -20 "$W/xlate.log"; echo "[RED] the translator did not build (log: $W/xlate.log)"; exit 1; }
  zsh "$G/build_spirv_tools.sh" "$W/spvtools" > "$W/spvtools.log" 2>&1 || { tail -20 "$W/spvtools.log"; echo "[RED] SPIRV-Tools did not build (log: $W/spvtools.log)"; exit 1; }
  cp "$W/xlate/lib/libdmsh_xlate.so" "$W/spvtools/libSPIRV-Tools-shared.so" "$S/lib/"
  python3 "$HERE/../../dm/gfx/tools/xlate_tree.py" --check-lib "$S/lib/libdmsh_xlate.so" || exit 1
  # libarm32_xlate.so (dm/tools/arm32_xlate.c, export arm32_xlate_nso): ARM32 AOT translator loaded via FFI for 32-bit profiles
  "${CC[@]}" -shared -fPIC -O2 -Wall -Wextra -Wno-unused-function -I"$HERE/../../dm/host" -o "$S/lib/libarm32_xlate.so" "$HERE/../../dm/tools/arm32_xlate.c" -Wl,-z,max-page-size=16384
  "$BIN/llvm-strip" --strip-debug "$S/lib/libarm32_xlate.so"
  if grep -qaF "$HOME" "$S/lib/libarm32_xlate.so"; then echo "[RED] $S/lib/libarm32_xlate.so names this machine's home folder"; exit 1; fi
fi

du -sh "$S"/lib/* "$S"/bin/*
