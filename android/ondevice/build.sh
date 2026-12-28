#!/usr/bin/env bash
# Builds the on-device packer's native side (android/ONDEVICE.md) on Linux or macOS, producing the stage the APK takes (build.gradle -PnxPackStage=<work dir>/stage):
#   python: the official CPython 3.14 Android build, Capstone 5 and python-lz4 built with the NDK, the Phase 4 hybrid Rust libnxpack.so
#           (tools-rs/crates/polar-android-jni: native Rust router for shader_split/vk_android_build/shader_layer/shader_sample/shader_seed/pack_android with lazy
#           dlopen of libpython3.14.so retained until Phase 6 cutover for any remaining unported script), libzbicdec.so (dm/third_party/zstd-zbic),
#           libcra.so (dm/gfx/tools/cra_unscramble.c), libdmsh_spv.so (dm/gfx/tools/dmsh_spv.c),
#           libueaes.so (dm/gfx/tools/ue_aes.c), and libpatchnso.so (dm/tools/patchnso_accel.c)
#   nxpack: rebuilds only libnxpack.so (Rust polar-android-jni) and bin/dm_pack_cli into an existing stage
#   tools:  the translator (dm/gfx/tools/dmsh_xlate_android/build.sh lib: libdmsh_xlate.so, NativeAOT, .NET 10 SDK) and SPIRV-Tools' validator
#           (build_spirv_tools.sh: libSPIRV-Tools-shared.so), which vk_android_build loads through FFI/ctypes on the phone
# Usage: build.sh <work dir> [all|python|tools|zbic|nxpack]   (default all; zbic adds only libzbicdec.so..libpatchnso.so to an existing stage;
#        nxpack rebuilds only libnxpack.so and dm_pack_cli; downloads and intermediate files go into the work dir)
# → <work dir>/stage/
#     lib/libpython3.14.so, libnxpack.so, libzbicdec.so, libzstdlegacy.so, libcra.so, libdmsh_spv.so, libueaes.so, libpatchnso.so, libdmsh_xlate.so, libarm32_xlate.so, libSPIRV-Tools-shared.so   the app's jniLibs (arm64-v8a)
#     python/lib/python3.14/                   the Python home: the standard library with lib-dynload/, site-packages/capstone (+ lib/libcapstone.so), site-packages/lz4
#     bin/dm_pack_cli                          the adb shell test runner (dm_pack_cli.c)
# The sources are pinned by version and SHA-256 (below; SPIRV-Tools by its Vulkan SDK tag); a mismatch stops the build. "python" makes the stage afresh, so run
# "tools" after it (all does both).
set -euo pipefail
shopt -s nullglob

W="${1:?usage: build.sh <work dir> [all|python|tools|zbic|nxpack]}"
WHAT="${2:-all}"
HERE="$(cd "$(dirname "$0")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"
mkdir -p "$W"
W="$(cd "$W" && pwd)"

if [ -n "${ANDROID_NDK_HOME:-}" ]; then
  NDK="$ANDROID_NDK_HOME"
else
  NDK="$({ ls -d "${ANDROID_HOME:-$HOME/Android/Sdk}"/ndk/* "$HOME"/Library/Android/sdk/ndk/* 2>/dev/null || true; } | sort -V | tail -1)"
fi
[ -n "$NDK" ] && [ -d "$NDK/toolchains/llvm/prebuilt" ] || { echo "[RED] no Android NDK (set ANDROID_NDK_HOME)"; exit 1; }
BIN="$(ls -d "$NDK"/toolchains/llvm/prebuilt/*/bin | head -1)"
CC=("$BIN/clang" --target=aarch64-linux-android31)
PYV=3.14.6

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d' ' -f1
  else
    shasum -a 256 "$1" | cut -d' ' -f1
  fi
}

fetch() {   # fetch <url> <sha256>
  local url="$1" want="$2" f
  f="$W/dl/$(basename "$url")"
  mkdir -p "$W/dl"
  if [ ! -f "$f" ]; then
    curl -sSfL -o "$f.part" "$url"
    mv "$f.part" "$f"
  fi
  [ "$(sha256_of "$f")" = "$want" ] || { echo "[RED] $f: SHA-256 mismatch"; exit 1; }
}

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

S="$W/stage"
if [[ "$WHAT" == all || "$WHAT" == python ]]; then
  fetch "https://www.python.org/ftp/python/$PYV/python-$PYV-aarch64-linux-android.tar.gz" 38bbe77d3167b5cd554e03b1021324926f09f3825202b065951dd7638e9c37e5
  fetch "https://files.pythonhosted.org/packages/dd/9c/28b11f64e2425774efb21c206a6e952cfce6e3e2ef3e4b63cdae32ccd8a5/capstone-5.0.7.tar.gz" 796bdd69b05fa124fc2aa2e74b9a0b3d4c4e7f3e02add5e583cf2f3bca282ede
  fetch "https://files.pythonhosted.org/packages/57/51/f1b86d93029f418033dddf9b9f79c8d2641e7454080478ee2aab5123173e/lz4-4.4.5.tar.gz" 5f0b9e53c1e82e88c10d7c180069363980136b9d7a8306c4dca4f760d60c39f0
  rm -rf "$W/src" "$W/py"
  mkdir -p "$W/src" "$W/py"
  tar -xzf "$W/dl/python-$PYV-aarch64-linux-android.tar.gz" -C "$W/py"
  tar -xzf "$W/dl/capstone-5.0.7.tar.gz" -C "$W/src"
  tar -xzf "$W/dl/lz4-4.4.5.tar.gz" -C "$W/src"
  P="$W/py/prefix"
  INC="$P/include/python3.14"
  SFX=cpython-314-aarch64-linux-android.so
  S="$W/stage"
  rm -rf "$S" "$W/build"
  mkdir -p "$S/lib" "$S/bin" "$S/python/lib" "$W/build"
  cp -R "$P/lib/python3.14" "$S/python/lib/"
  rm -rf "$S/python/lib/python3.14"/{test,idlelib,tkinter,turtledemo,ensurepip,lib2to3} \
    "$S/python/lib/python3.14/lib-dynload/_ctypes_test.$SFX" \
    "$S/python/lib/python3.14/lib-dynload"/*test*."$SFX"
  SP="$S/python/lib/python3.14/site-packages"
  mkdir -p "$SP"
  # Capstone 5.0.7: the C library (ARM and AArch64: the rewriter reads AArch64, the Thumb normalizer of a 32-bit ARM profile reads ARM/Thumb) by CMake, the Python package as published (it loads capstone/lib/libcapstone.so with ctypes)
  cmake -S "$W/src/capstone-5.0.7/src" -B "$W/build/capstone" -G Ninja -DCMAKE_TOOLCHAIN_FILE="$NDK/build/cmake/android.toolchain.cmake" -DANDROID_ABI=arm64-v8a -DANDROID_PLATFORM=android-31 \
    -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=ON -DCAPSTONE_ARCHITECTURE_DEFAULT=OFF -DCAPSTONE_ARM_SUPPORT=ON -DCAPSTONE_ARM64_SUPPORT=ON -DCAPSTONE_BUILD_TESTS=OFF -DCAPSTONE_BUILD_CSTOOL=OFF \
    -DCAPSTONE_INSTALL=OFF -DCMAKE_SHARED_LINKER_FLAGS="-Wl,-z,max-page-size=16384" > "$W/build/capstone.log"
  ninja -C "$W/build/capstone" >> "$W/build/capstone.log"
  cp -R "$W/src/capstone-5.0.7/capstone" "$SP/"
  mkdir -p "$SP/capstone/lib"
  cp -L "$W/build/capstone/libcapstone.so" "$SP/capstone/lib/libcapstone.so"
  "$BIN/llvm-strip" --strip-debug "$SP/capstone/lib/libcapstone.so"   # its debug info names the build folder (this machine's paths); the NDK's own strip, as $CC, on any host
  # python-lz4 4.4.5: lz4 and lz4.block (the rewriter's NSO reader needs nothing else), its C extensions against the Android Python
  L="$W/src/lz4-4.4.5"
  mkdir -p "$SP/lz4/block"
  cp $L/lz4/__init__.py $L/lz4/version.py $SP/lz4/
  cp $L/lz4/block/__init__.py $SP/lz4/block/
  EXT=(-shared -fPIC -O2 -I"$INC" -I"$L/lz4libs" -L"$P/lib" -lpython3.14 -Wl,-z,max-page-size=16384)
  "${CC[@]}" "${EXT[@]}" -o $SP/lz4/_version.$SFX "$L/lz4/_version.c" "$L/lz4libs/lz4.c" "$L/lz4libs/lz4hc.c"
  "${CC[@]}" "${EXT[@]}" -o $SP/lz4/block/_block.$SFX "$L/lz4/block/_block.c" "$L/lz4libs/lz4.c" "$L/lz4libs/lz4hc.c"
  # Keep libpython3.14.so in jniLibs for Phase 4 lazy dlopen fallback (pack_android.py / patch_nso.py)
  cp "$P/lib/libpython3.14.so" "$S/lib/"
  build_nxpack
  find "$S/python" -name __pycache__ -prune -exec rm -rf {} +
fi
if [[ "$WHAT" == nxpack ]]; then
  [ -d "$S/lib" ] || { echo "[RED] $S has no lib/: run build.sh $W python first"; exit 1; }
  mkdir -p "$S/bin"
  build_nxpack
fi
if [[ "$WHAT" == all || "$WHAT" == python || "$WHAT" == zbic ]]; then
  # libzbicdec.so (dm/third_party/zstd-zbic: zstd 1.5.7's decoder, BSD, with an MIT reader of ZBIC's entropy tables): the ZBIC segments of system 22.0.0+
  # modules, which nso.py loads through ctypes by its bare name, as vk_android_build.py does libdmsh_xlate.so. An earlier stage's GPLv2 zbic package goes.
  [ -d "$S/lib" ] || { echo "[RED] $S has no lib/: run build.sh $W python first"; exit 1; }
  rm -rf "$S/python/lib/python3.14/site-packages"/zbic.* "$S/python/lib/python3.14/site-packages"/zbic-*.dist-info
  sh "$HERE/../../dm/third_party/zstd-zbic/build.sh" "$S/lib/libzbicdec.so" "${CC[@]}" -Wall
  "$BIN/llvm-strip" --strip-debug "$S/lib/libzbicdec.so"
  if grep -qaF "$HOME" "$S/lib/libzbicdec.so"; then echo "[RED] $S/lib/libzbicdec.so names this machine's home folder"; exit 1; fi
  # libzstdlegacy.so (dm/third_party/zstd-zbic build_legacy.sh): zstd 0.4's decoder for the pre-standard frames some games' archives hold
  # (Ni no Kuni's VFS3 PACK assets), which shader_split loads by name; a PC uses a system libzstd with legacy support or the zstd tool
  sh "$HERE/../../dm/third_party/zstd-zbic/build_legacy.sh" "$S/lib/libzstdlegacy.so" "${CC[@]}" -Wall
  "$BIN/llvm-strip" --strip-debug "$S/lib/libzstdlegacy.so"
  if grep -qaF "$HOME" "$S/lib/libzstdlegacy.so"; then echo "[RED] $S/lib/libzstdlegacy.so names this machine's home folder"; exit 1; fi
  # libcra.so (dm/gfx/tools/cra_unscramble.c): kept during Phase 4 for compatibility; removed in Phase 6 cutover
  "${CC[@]}" -shared -fPIC -O2 -Wall -Werror -ffile-prefix-map="$HERE/../.."=. -Wl,-soname,libcra.so -Wl,-z,max-page-size=16384 -o "$S/lib/libcra.so" "$HERE/../../dm/gfx/tools/cra_unscramble.c"
  "$BIN/llvm-strip" --strip-debug "$S/lib/libcra.so"
  if grep -qaF "$HOME" "$S/lib/libcra.so"; then echo "[RED] $S/lib/libcra.so names this machine's home folder"; exit 1; fi
  # libdmsh_spv.so (dm/gfx/tools/dmsh_spv.c): kept during Phase 4 for compatibility; removed in Phase 6 cutover
  "${CC[@]}" -shared -fPIC -O2 -Wall -Wextra -Werror -ffile-prefix-map="$HERE/../.."=. -Wl,-soname,libdmsh_spv.so -Wl,-z,max-page-size=16384 -o "$S/lib/libdmsh_spv.so" "$HERE/../../dm/gfx/tools/dmsh_spv.c"
  "$BIN/llvm-strip" --strip-debug "$S/lib/libdmsh_spv.so"
  if grep -qaF "$HOME" "$S/lib/libdmsh_spv.so"; then echo "[RED] $S/lib/libdmsh_spv.so names this machine's home folder"; exit 1; fi
  # libueaes.so (dm/gfx/tools/ue_aes.c): kept during Phase 4 for compatibility; removed in Phase 6 cutover
  "${CC[@]}" -shared -fPIC -O2 -Wall -Wextra -Werror -ffile-prefix-map="$HERE/../.."=. -Wl,-soname,libueaes.so -Wl,-z,max-page-size=16384 -o "$S/lib/libueaes.so" "$HERE/../../dm/gfx/tools/ue_aes.c"
  "$BIN/llvm-strip" --strip-debug "$S/lib/libueaes.so"
  if grep -qaF "$HOME" "$S/lib/libueaes.so"; then echo "[RED] $S/lib/libueaes.so names this machine's home folder"; exit 1; fi
  # libpatchnso.so (dm/tools/patchnso_accel.c): native C99 accelerator for x18/scan/spin pre-filter loops in patch_nso.py (loaded optionally via ctypes, releases GIL)
  "${CC[@]}" -shared -fPIC -O2 -Wall -Wextra -Werror -ffile-prefix-map="$HERE/../.."=. -Wl,-soname,libpatchnso.so -Wl,-z,max-page-size=16384 -o "$S/lib/libpatchnso.so" "$HERE/../../dm/tools/patchnso_accel.c"
  "$BIN/llvm-strip" --strip-debug "$S/lib/libpatchnso.so"
  if grep -qaF "$HOME" "$S/lib/libpatchnso.so"; then echo "[RED] $S/lib/libpatchnso.so names this machine's home folder"; exit 1; fi
fi
if [[ "$WHAT" == all || "$WHAT" == tools ]]; then
  [ -d "$S/lib" ] || { echo "[RED] $S has no lib/: run build.sh $W python first"; exit 1; }
  G="$HERE/../../dm/gfx/tools/dmsh_xlate_android"
  zsh "$G/build.sh" "$W/xlate" lib > "$W/xlate.log" 2>&1 || { tail -20 "$W/xlate.log"; echo "[RED] the translator did not build (log: $W/xlate.log)"; exit 1; }
  zsh "$G/build_spirv_tools.sh" "$W/spvtools" > "$W/spvtools.log" 2>&1 || { tail -20 "$W/spvtools.log"; echo "[RED] SPIRV-Tools did not build (log: $W/spvtools.log)"; exit 1; }
  cp $W/xlate/lib/libdmsh_xlate.so $W/spvtools/libSPIRV-Tools-shared.so $S/lib/
  python3 $HERE/../../dm/gfx/tools/xlate_tree.py --check-lib $S/lib/libdmsh_xlate.so || exit 1   # built from this tree (build.gradle checks it again at every APK build)
  # libarm32_xlate.so (dm/tools/arm32_xlate.c, export arm32_xlate_nso): the ARM32 AOT translator as a library, which the phone's
  # in-process packer calls for a 32-bit game (arm32_thumb.py). A PC compiles the command-line tool instead (pack_android.py)
  "${CC[@]}" -shared -fPIC -O2 -Wall -Wextra -Wno-unused-function -I"$HERE/../../dm/host" -o "$S/lib/libarm32_xlate.so" "$HERE/../../dm/tools/arm32_xlate.c" -Wl,-z,max-page-size=16384
  "$BIN/llvm-strip" --strip-debug "$S/lib/libarm32_xlate.so"
  if grep -qaF "$HOME" "$S/lib/libarm32_xlate.so"; then echo "[RED] $S/lib/libarm32_xlate.so names this machine's home folder"; exit 1; fi
fi
du -sh "$S"/lib/* "$S/python" "$S"/bin/*
