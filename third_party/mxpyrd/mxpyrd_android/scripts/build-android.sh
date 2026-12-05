#!/bin/bash
# Builds the Go core as an Android AAR and the release APKs.
# Usage: scripts/build-android.sh [version]   (default: version in app/pubspec.yaml)
set -euo pipefail
. /etc/profile.d/mxpyrd-mobile.sh 2>/dev/null || . /etc/profile.d/lanrd-mobile.sh 2>/dev/null || true  # workspace image still writes lanrd-mobile.sh
cd "$(dirname "$0")/.."
ROOT=$PWD
mkdir -p app/android/app/libs dist
(cd core && gomobile init >/dev/null 2>&1 || true
 gomobile bind -target=android/arm64,android/arm,android/amd64 -androidapi 24 -ldflags "-s -w" -trimpath \
   -o "$ROOT/app/android/app/libs/mxpyrdcore.aar" ./mobile)
VER=${1:-$(grep '^version:' app/pubspec.yaml | sed 's/version: *//; s/+.*//')}
cd app
flutter pub get
flutter build apk --release --split-per-abi --build-name "$VER"
flutter build apk --release --build-name "$VER"
rm -f "$ROOT"/dist/*.apk
for f in build/app/outputs/flutter-apk/app-*release.apk; do
  n=$(basename "$f" .apk)            # app-arm64-v8a-release / app-release
  abi=${n#app-}; abi=${abi%-release}
  [ "$abi" = "release" ] && abi=universal
  cp "$f" "$ROOT/dist/mxpy_rd_mobile_android_${abi}_v${VER}.apk"
done
cp "$ROOT/使用说明.txt" "$ROOT/dist/"
ls -la "$ROOT/dist"
