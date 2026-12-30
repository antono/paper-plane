#!/usr/bin/env bash
# Applies the patches of build-aux/android/patches to the subprojects that
# `pixiewood prepare` downloaded: gtk-<name>.patch to subprojects/gtk.
# pixiewood takes patches only from its own directory, so this runs after
# it. It is idempotent: a patch already applied is skipped.
#
#   build-aux/android/patch-subprojects.sh

set -euo pipefail

cd "$(dirname "$0")/../.."
status=0

for patch in build-aux/android/patches/*.patch; do
  name=$(basename "$patch")
  subproject=subprojects/${name%%-*}
  if [ ! -d "$subproject" ]; then
    echo "$name: $subproject is missing, run pixiewood prepare first"
    status=1
  elif git -C "$subproject" apply --reverse --check "$PWD/$patch" 2>/dev/null; then
    echo "$name: already applied"
  elif git -C "$subproject" apply "$PWD/$patch"; then
    echo "$name: applied"
  else
    echo "$name: does not apply to $subproject, which may have moved on"
    status=1
  fi
done

exit $status
