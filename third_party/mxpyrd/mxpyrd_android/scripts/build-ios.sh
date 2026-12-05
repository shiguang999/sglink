#!/bin/bash
# Run on macOS with Xcode, Go and Flutter installed.
# Builds Mxpyrdcore.xcframework, then the iOS app (unsigned unless you set up signing in Xcode).
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT=$PWD
go install golang.org/x/mobile/cmd/gomobile@latest golang.org/x/mobile/cmd/gobind@latest
(cd core && gomobile init && gomobile bind -target=ios,iossimulator -iosversion 13.0 -ldflags "-s -w" -trimpath \
   -o "$ROOT/app/ios/Mxpyrdcore.xcframework" ./mobile)
cd app
flutter pub get
# First time: open ios/Runner.xcworkspace in Xcode, drag ios/Mxpyrdcore.xcframework into
# Runner > Frameworks (Embed: Do Not Embed — it is a static framework), add
# VideoToolbox.framework, set your Team, then:
flutter build ipa --release || flutter build ios --release --no-codesign
