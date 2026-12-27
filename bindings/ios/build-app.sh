#!/usr/bin/env bash
# 构建 SgLink iOS 模拟器 App（x86_64 iOS 15.5），产物 /tmp/SgLinkDemo.app
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
: "${DEVELOPER_DIR:=/Applications/Xcode.app/Contents/Developer}"
export DEVELOPER_DIR PATH="$DEVELOPER_DIR/usr/bin:$PATH"
SDK="$DEVELOPER_DIR/Platforms/iPhoneSimulator.platform/Developer/SDKs/iPhoneSimulator.sdk"
APP=/tmp/SgLinkDemo.app
rm -rf "$APP" && mkdir -p "$APP"
xcrun --sdk iphonesimulator swiftc \
  -target x86_64-apple-ios15.5-simulator -sdk "$SDK" \
  -import-objc-header "$ROOT/bindings/ios/SgLinkCore-Bridging-Header.h" \
  -I "$ROOT/crates/platform/sglink-ffi/include" \
  -L "$ROOT/bindings/ios/SgLinkCore.xcframework/ios-x86_64-simulator" -lsglink_ffi \
  -framework UIKit -o "$APP/SgLinkDemo" \
  "$ROOT/bindings/ios/app/main.swift" "$ROOT/bindings/ios/SgLinkDemo.swift" 2>&1 | grep -vE '^ld: warning' || true
cp "$ROOT/bindings/ios/app/Info.plist" "$APP/Info.plist"
codesign -s - --force "$APP" >/dev/null 2>&1 || true
echo ">> $APP"
