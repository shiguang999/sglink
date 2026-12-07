#!/usr/bin/env bash
# 构建 SgLink iOS 静态库与 SgLinkCore.xcframework（需 Xcode + iOS SDK）
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
: "${DEVELOPER_DIR:=/Applications/Xcode.app/Contents/Developer}"
export DEVELOPER_DIR
export PATH="$HOME/.cargo/bin:$PATH"

echo ">> rust targets"
rustup target add aarch64-apple-ios x86_64-apple-ios >/dev/null 2>&1 || true

echo ">> build device + simulator slices"
cargo build --release -p sglink-ffi --target aarch64-apple-ios
cargo build --release -p sglink-ffi --target x86_64-apple-ios

echo ">> create xcframework"
cd "$ROOT/bindings/ios"
rm -rf SgLinkCore.xcframework
"$DEVELOPER_DIR/usr/bin/xcodebuild" -create-xcframework \
  -library "$ROOT/target/aarch64-apple-ios/release/libsglink_ffi.a" \
  -library "$ROOT/target/x86_64-apple-ios/release/libsglink_ffi.a" \
  -output SgLinkCore.xcframework
find SgLinkCore.xcframework -name '*.a' -exec sh -c 'echo "  $1: $(lipo -archs "$1")"' _ {} \;
echo ">> done: $ROOT/bindings/ios/SgLinkCore.xcframework"
