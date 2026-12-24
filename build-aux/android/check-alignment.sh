#!/usr/bin/env bash
# Checks that every library of an APK is aligned to pages of 16 KiB, which
# Android 15 and later ask for: the LOAD segments of each ELF file, and the
# offset of each uncompressed library in the ZIP file.
#
# Run in the android dev shell (nix develop .#android):
#   build-aux/android/check-alignment.sh [apk...]
# Without arguments it checks the APKs pixiewood built.

set -euo pipefail

bin=$(echo "$ANDROID_NDK_ROOT"/toolchains/llvm/prebuilt/*/bin)
apks=("$@")
if [ ${#apks[@]} -eq 0 ]; then
  apks=(.pixiewood/android/app/build/outputs/apk/*/*.apk)
fi

tmp=$(mktemp -d)
trap 'rm -r -- "$tmp"' EXIT
status=0

for apk in "${apks[@]}"; do
  dir=$tmp/$(basename "$apk")
  mkdir -p "$dir"
  unzip -q "$apk" 'lib/*' -d "$dir"
  for lib in "$dir"/lib/*/*.so; do
    name=${lib#"$dir"/}
    # The alignment of every LOAD segment must be 2**14 or more.
    for align in $("$bin/llvm-readelf" -lW "$lib" | awk '$1 == "LOAD" { print $NF }'); do
      if (( align < 16384 )); then
        echo "$apk: $name: LOAD segments aligned to $align, not 16 KiB"
        status=1
        break
      fi
    done
  done
  # zipalign -P 16 checks the offsets of the uncompressed libraries.
  zipalign=$(ls "$ANDROID_HOME"/build-tools/*/zipalign | sort -V | tail -1)
  if ! "$zipalign" -c -P 16 4 "$apk" >/dev/null; then
    echo "$apk: libraries not aligned to 16 KiB in the ZIP file"
    status=1
  fi
done

[ $status -eq 0 ] && echo "All libraries are aligned to 16 KiB"
exit $status
