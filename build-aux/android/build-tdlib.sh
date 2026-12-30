#!/usr/bin/env bash
# Builds libtdjson for Android with the scripts of TDLib (example/android),
# into prefixes that the local-tdlib feature of tdlib-rs takes:
#   _android/deps/<abi>/lib/libtdjson.so
#
# Run in the android dev shell (nix develop .#android), from the root of the
# repository:
#   build-aux/android/build-tdlib.sh [abi...]
#
# The revision is the one of the TDLib of flake.nix (1.8.71), whose schema
# is crates/tdlib-rs/tl/api_1.8.71.tl.

set -euo pipefail

TD_REV=f10611ee1f03f91ddae8185483a1ccfd3d664668
NDK_VERSION=$(basename "$ANDROID_NDK_ROOT")
API_LEVEL=31 # the minimum SDK of the projects pixiewood generates
ABIS=${*:-arm64-v8a x86_64}

root=$(pwd)/_android
td=$root/td
mkdir -p "$root"

if [ ! -d "$td" ]; then
  git clone https://github.com/tdlib/td.git "$td"
fi
git -C "$td" checkout -q "$TD_REV"

cd "$td/example/android"

if [ ! -d third-party/openssl ]; then
  ./build-openssl.sh "$ANDROID_HOME" "$NDK_VERSION" third-party/openssl
fi

# The SDK of Nix is read-only and has CMake under its own version: the
# script only reads it, and finds CMake on PATH.
./build-tdlib.sh "$ANDROID_HOME" "$NDK_VERSION" third-party/openssl c++_static JSON "$API_LEVEL" "$ABIS"

for abi in $ABIS; do
  prefix=$root/deps/$abi
  rm -f "$prefix/lib/libtdjson.so"
  mkdir -p "$prefix/lib" "$prefix/include/td/telegram"
  cp tdlib/libs/"$abi"/libtdjson.so "$prefix/lib/"
  cp "$td"/td/telegram/td_json_client.h "$td"/td/telegram/td_log.h "$prefix/include/td/telegram/"
  echo "TDLib for $abi: $prefix"
done
