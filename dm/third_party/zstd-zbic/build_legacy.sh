#!/bin/sh
# Builds libzstdlegacy (README.md "The v0.4 decoder"): build_legacy.sh <output library> [compiler and its flags...]   (default: cc, a shared library for this machine)
# android/ondevice/build.sh builds the phone's libzstdlegacy.so with the NDK's clang through it.
set -e
OUT=${1:?usage: build_legacy.sh <output library> [compiler and flags...]}; shift
[ $# -gt 0 ] || set -- cc
Z=$(cd "$(dirname "$0")" && pwd)
case $(uname -s) in
  Darwin) SHARED="-dynamiclib -Wl,-exported_symbol,_ZSTDv04_decompress";;
  *) SHARED="-shared -Wl,-Bsymbolic -Wl,-soname,$(basename "$OUT") -Wl,--version-script=$Z/legacy.map";;
esac
for a in "$@"; do case $a in --target=*android*) SHARED="-shared -Wl,-Bsymbolic -Wl,-soname,$(basename "$OUT") -Wl,--version-script=$Z/legacy.map -Wl,-z,max-page-size=16384";; esac; done
# Only lib/legacy/zstd_v04.c and the two common files it needs; the version script exports ZSTDv04_decompress alone.
"$@" $SHARED -fPIC -O2 -DNDEBUG -DZSTD_DISABLE_ASM -DDEBUGLEVEL=0 -ffile-prefix-map="$Z"=zstd-zbic -I"$Z/lib/common" \
  -o "$OUT" \
  "$Z/lib/legacy/zstd_v04.c" "$Z/lib/common/debug.c" "$Z/lib/common/error_private.c"
