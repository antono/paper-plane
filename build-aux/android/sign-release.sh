#!/usr/bin/env bash
# Signs the release APKs that pixiewood built (Gradle leaves them unsigned,
# and Android installs no unsigned APK), with their libraries aligned to
# 16 KiB pages, into app-<abi>-release.apk next to them.
#
# Run in the android dev shell (nix develop .#android):
#   build-aux/android/sign-release.sh
#
# The key is the debug key of the Android SDK unless KEYSTORE (and
# KEYSTORE_PASS, KEY_ALIAS) name another: an APK signed with it installs
# over the debug builds, which keeps their data, but it is no key to
# publish with.

set -euo pipefail

keystore=${KEYSTORE:-$HOME/.android/debug.keystore}
pass=${KEYSTORE_PASS:-android}
alias=${KEY_ALIAS:-androiddebugkey}
tools=$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -1)
out=.pixiewood/android/app/build/outputs/apk/release

shopt -s nullglob
unsigned=("$out"/*-release-unsigned.apk)
if [ ${#unsigned[@]} -eq 0 ]; then
  echo "No unsigned release APK in $out: build with pixiewood --release" >&2
  exit 1
fi

for apk in "${unsigned[@]}"; do
  signed=${apk%-unsigned.apk}.apk
  "$tools/zipalign" -f -P 16 4 "$apk" "$signed.aligned"
  "$tools/apksigner" sign --ks "$keystore" --ks-pass "pass:$pass" \
    --ks-key-alias "$alias" --out "$signed" "$signed.aligned"
  rm -f -- "$signed.aligned" "$signed.idsig"
  echo "$signed"
done
