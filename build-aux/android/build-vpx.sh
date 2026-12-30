#!/usr/bin/env bash
# Builds the VP8/VP9 decoders of libvpx for Android (the video stickers),
# as a static library, into _android/deps/<abi>/{lib,include}.
#
# Run in the android dev shell (nix develop .#android), from the root of the
# repository:
#   build-aux/android/build-vpx.sh [abi...]
#
# The generic target leaves out the assembly of libvpx: slower decoding, but
# no NASM or per-ABI flags, which is enough for the small video stickers.

set -euo pipefail

VPX_VERSION=1.15.0
API_LEVEL=31
ABIS=${*:-arm64-v8a x86_64}

root=$(pwd)/_android
src=$root/libvpx-$VPX_VERSION
toolchain=$ANDROID_NDK_ROOT/toolchains/llvm/prebuilt/linux-x86_64/bin
mkdir -p "$root"

if [ ! -d "$src" ]; then
  curl -sfL "https://github.com/webmproject/libvpx/archive/refs/tags/v$VPX_VERSION.tar.gz" | tar xz -C "$root"
fi

for abi in $ABIS; do
  case $abi in
    arm64-v8a) triple=aarch64-linux-android ;;
    x86_64) triple=x86_64-linux-android ;;
    *) echo "Unknown ABI $abi" >&2; exit 1 ;;
  esac
  prefix=$root/deps/$abi
  build=$root/build-vpx-$abi
  rm -rf "$build"
  mkdir -p "$build"
  (
    cd "$build"
    CC=$toolchain/$triple$API_LEVEL-clang \
    CXX=$toolchain/$triple$API_LEVEL-clang++ \
    AR=$toolchain/llvm-ar \
    LD=$toolchain/$triple$API_LEVEL-clang \
    STRIP=$toolchain/llvm-strip \
      "$src"/configure --target=generic-gnu --prefix="$prefix" \
        --enable-pic --disable-vp8-encoder --disable-vp9-encoder --disable-examples --disable-tools \
        --disable-docs --disable-unit-tests --enable-vp8 --enable-vp9 \
        --disable-shared --enable-static
    make -j"$(nproc)"
    make install
  )
  echo "libvpx for $abi: $prefix"
done
