#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# 构建 SgLink Android 壳 APK（无需 Gradle）：Rust FFI → JNI → javac/d8/aapt2/zipalign/apksigner
#
# 依赖：Android SDK（build-tools 34, platform android-34, NDK 26.x）、JDK（Android Studio 自带 JBR）、
#       rustup target x86_64-linux-android（模拟器）或 aarch64-linux-android（真机）
#
# 用法：./scripts/build-android-shell.sh [abi]
#   abi 默认 x86_64（模拟器），可传 arm64-v8a（真机）
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}"
STUDIO_APP="${ANDROID_STUDIO_APP:-$HOME/Applications/Android Studio.app}"
JBR="${JAVA_HOME:-$STUDIO_APP/Contents/jbr/Contents/Home}"
BUILD_TOOLS="${BUILD_TOOLS:-34.0.0}"
BT="$SDK/build-tools/$BUILD_TOOLS"
RES="$SDK/platforms/android-34/android.jar"
NDK="${ANDROID_NDK_HOME:-$(ls -d "$SDK"/ndk/* 2>/dev/null | sort -V | tail -1)}"
TC="$NDK/toolchains/llvm/prebuilt/darwin-x86_64/bin"

ABI_ARG="${1:-x86_64}"
case "$ABI_ARG" in
  x86_64) TARGET=x86_64-linux-android; ABI=x86_64; CLANG=x86_64-linux-android24-clang;;
  arm64-v8a) TARGET=aarch64-linux-android; ABI=arm64-v8a; CLANG=aarch64-linux-android24-clang;;
  *) echo "unsupported abi: $ABI_ARG" >&2; exit 2;;
esac

export PATH="$HOME/.cargo/bin:$JBR/bin:$PATH" JAVA_HOME="$JBR" CARGO_HOME="${CARGO_HOME:-/tmp/cargo-home}"
UPPER=$(echo "$TARGET" | tr 'a-z-' 'A-Z_')
export "CC_$UPPER=$TC/$CLANG"
export "CXX_${UPPER}=$TC/${CLANG}++"
export "AR_$UPPER=$TC/llvm-ar"
export "CARGO_TARGET_${UPPER}_LINKER=$TC/$CLANG"

echo ">> rust ffi ($TARGET)"
cargo build --release -p sglink-ffi --target "$TARGET" >/tmp/android-ffi.log 2>&1

echo ">> jni ($ABI)"
"$TC/${CLANG}++" -shared -fPIC -std=c++17 -O2 \
  -I "$ROOT/crates/platform/sglink-ffi/include" -I "$ROOT/bindings/android/jni" \
  -o /tmp/libsglink_jni.so "$ROOT/bindings/android/jni/sglink_jni.cpp" \
  "$ROOT/target/$TARGET/release/libsglink_ffi.a" -llog -landroid -lc++_shared

echo ">> java + dex + apk"
cd "$ROOT/apps/android-shell"
rm -rf build/classes build/stage build/sglink-app-signed.apk
mkdir -p build/classes build/stage/lib/"$ABI"
"$JBR/bin/javac" -source 8 -target 8 -classpath "$RES" -d build/classes \
  $(find src -name '*.java') 2>/dev/null
"$BT/d8" --lib "$RES" --min-api 24 --output build/ --release \
  $(find build/classes -name '*.class') 2>/dev/null
cp build/classes.dex build/stage/
cp /tmp/libsglink_jni.so build/stage/lib/"$ABI"/
cp "$NDK/toolchains/llvm/prebuilt/darwin-x86_64/sysroot/usr/lib/$TARGET/libc++_shared.so" \
  build/stage/lib/"$ABI"/
"$BT/aapt2" link -o build/base.apk -I "$RES" --manifest AndroidManifest.xml \
  --min-sdk-version 24 --target-sdk-version 34
cd build/stage && unzip -oq ../base.apk
zip -q -X -0 -r ../raw.apk resources.arsc
zip -q -X -r ../raw.apk AndroidManifest.xml classes.dex lib
cd "$ROOT/apps/android-shell/build"
"$BT/zipalign" -f -p 4 raw.apk aligned.apk
"$BT/apksigner" sign --ks "$HOME/.android/debug.keystore" --ks-pass pass:android \
  --key-pass pass:android --ks-key-alias androiddebugkey \
  --out sglink-app-signed.apk aligned.apk 2>/dev/null
echo ">> apk: $ROOT/apps/android-shell/build/sglink-app-signed.apk"
