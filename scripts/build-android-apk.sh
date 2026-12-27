#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# 构建可安装到真机的 SgLink Android APK（arm64-v8a + x86_64 双 ABI）
#
# 依赖：Android SDK（build-tools 34 / platform android-34）、NDK 26、JDK（Android Studio JBR）
# 用法：./scripts/build-android-apk.sh [输出目录]   默认 dist/mobile
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${1:-$ROOT/dist/mobile}"
mkdir -p "$OUT_DIR"

SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}"
JBR="${JAVA_HOME:-$HOME/Applications/Android Studio.app/Contents/jbr/Contents/Home}"
BT="$SDK/build-tools/34.0.0"
RES="$SDK/platforms/android-34/android.jar"
NDK="${ANDROID_NDK_HOME:-$(ls -d "$SDK"/ndk/* 2>/dev/null | sort -V | tail -1)}"
case "$(uname -s)" in
  Darwin) HOST_TAG="darwin-x86_64" ;;
  Linux) HOST_TAG="linux-x86_64" ;;
  MINGW*|MSYS*|CYGWIN*) HOST_TAG="windows-x86_64" ;;
  *) HOST_TAG="linux-x86_64" ;;
esac
TC="$NDK/toolchains/llvm/prebuilt/$HOST_TAG/bin"
export PATH="$HOME/.cargo/bin:$JBR/bin:$PATH" JAVA_HOME="$JBR"

APK_DIR="$ROOT/apps/android-shell"
STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
mkdir -p "$STAGE/lib/arm64-v8a" "$STAGE/lib/x86_64" "$STAGE/classes"

build_abi() {
  local triple="$1" abi="$2" clang="$3" upper
  upper=$(echo "$triple" | tr 'a-z-' 'A-Z_')
  echo ">> rust ffi $triple"
  local target_dir="/tmp/sglink-android-target"
  # cc-rs（ring 等）会直接 exec `<triple>-clang`，NDK 只有带 API 级别的名字，
  # 因此做临时软链并把它放到 PATH 最前面（在子 shell 内生效）。
  (
    fake_bin=$(mktemp -d)
    # 包装器脚本（NDK 的 *-clang 是相对路径的 shell 包装，不能直接软链）
    printf '#!/bin/sh\nexec "%s" "$@"\n' "$TC/$clang" > "$fake_bin/$triple-clang"
    printf '#!/bin/sh\nexec "%s" "$@"\n' "$TC/${clang}++" > "$fake_bin/$triple-clang++"
    printf '#!/bin/sh\nexec "%s" "$@"\n' "$TC/llvm-ar" > "$fake_bin/$triple-ar"
    printf '#!/bin/sh\nexec "%s" "$@"\n' "$TC/llvm-ranlib" > "$fake_bin/$triple-ranlib" 2>/dev/null || \
      printf '#!/bin/sh\nexec "%s" "$@"\n' "$TC/llvm-ar" > "$fake_bin/$triple-ranlib"
    chmod +x "$fake_bin/$triple-clang" "$fake_bin/$triple-clang++" "$fake_bin/$triple-ar" "$fake_bin/$triple-ranlib"
    (
      export PATH="$fake_bin:$PATH"
      export CARGO_TARGET_DIR="$target_dir"
      export CARGO_HOME="${CARGO_HOME:-/tmp/cargo-home}"
      export "CC_$upper=$TC/$clang"
      export "CXX_${upper}=$TC/$clang++"
      export "AR_$upper=$TC/llvm-ar"
      export "CARGO_TARGET_${upper}_LINKER=$TC/$clang"
      cargo build --release -p sglink-ffi --target "$triple" >/tmp/android-ffi-$abi.log 2>&1
    )
    rm -rf "$fake_bin"
  )
  echo ">> jni $abi"
  "$TC/${clang}++" -shared -fPIC -std=c++17 -O2 \
    -I "$ROOT/crates/platform/sglink-ffi/include" -I "$ROOT/bindings/android/jni" \
    -o "$STAGE/lib/$abi/libsglink_jni.so" \
    "$ROOT/bindings/android/jni/sglink_jni.cpp" \
    "$target_dir/$triple/release/libsglink_ffi.a" -llog -landroid -lc++_shared
  cp "$NDK/toolchains/llvm/prebuilt/$HOST_TAG/sysroot/usr/lib/$triple/libc++_shared.so" \
    "$STAGE/lib/$abi/"
}

build_abi aarch64-linux-android arm64-v8a aarch64-linux-android24-clang
build_abi x86_64-linux-android x86_64 x86_64-linux-android24-clang

echo ">> java + dex"
"$JBR/bin/javac" -source 8 -target 8 -classpath "$RES" -d "$STAGE/classes" \
  $(find "$APK_DIR/src" -name '*.java') 2>/dev/null
"$BT/d8" --lib "$RES" --min-api 24 --output "$STAGE/" --release \
  $(find "$STAGE/classes" -name '*.class') 2>/dev/null

# CI 环境可能没有 debug keystore，自动生成一个
if [ ! -f "$HOME/.android/debug.keystore" ]; then
  mkdir -p "$HOME/.android"
  "$JBR/bin/keytool" -genkeypair -keystore "$HOME/.android/debug.keystore" -storepass android \
    -keypass android -alias androiddebugkey -dname "CN=Android Debug,O=Android,C=US" \
    -keyalg RSA -keysize 2048 -validity 10000 >/dev/null 2>&1
fi

echo ">> compile resources"
if [ -d "$APK_DIR/res" ]; then
  rm -f "$STAGE/compiled.zip"
  "$BT/aapt2" compile --dir "$APK_DIR/res" -o "$STAGE/compiled.zip" || { echo "aapt2 compile failed" >&2; exit 1; }
fi

echo ">> package"
RES_ARG=""
[ -f "$STAGE/compiled.zip" ] && RES_ARG="$STAGE/compiled.zip"
"$BT/aapt2" link -o "$STAGE/base.apk" -I "$RES" $RES_ARG --manifest "$APK_DIR/AndroidManifest.xml" \
  --min-sdk-version 24 --target-sdk-version 34
cd "$STAGE"
# aapt2 已把 AndroidManifest.xml / resources.arsc 打进 base.apk；这里解出后合并 dex + so
unzip -oq base.apk
rm -f base.apk
[ -f resources.arsc ] || { echo "missing resources.arsc" >&2; exit 1; }
zip -q -X -0 -r raw.apk resources.arsc
zip -q -X -r raw.apk AndroidManifest.xml classes.dex lib
# 资源文件（res/xml 等编译产物）必须一起打包，否则无障碍服务等资源引用解析不到
if [ -d res ]; then
  zip -q -X -r raw.apk res
fi
"$BT/zipalign" -f -p 4 raw.apk aligned.apk
"$BT/apksigner" sign --ks "$HOME/.android/debug.keystore" --ks-pass pass:android \
  --key-pass pass:android --ks-key-alias androiddebugkey \
  --out "$OUT_DIR/sglink-android-arm64.apk" aligned.apk 2>/dev/null
echo ">> APK: $OUT_DIR/sglink-android-arm64.apk"
"$BT/aapt2" dump badging "$OUT_DIR/sglink-android-arm64.apk" 2>/dev/null | head -2
