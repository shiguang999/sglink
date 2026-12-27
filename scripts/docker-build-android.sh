#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# 在 Docker 中构建 Android 精简壳 APK（arm64-v8a + x86_64 双 ABI）
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IMAGE="${SGLINK_ANDROID_IMAGE:-sglink-android-builder:latest}"

echo ">> 构建镜像（首次下载 SDK/NDK，较慢）"
docker build -q -t "$IMAGE" -f "$ROOT/docker/android/Dockerfile" "$ROOT/docker/android"

echo ">> 容器内构建 APK"
docker run --rm -v "$ROOT:/src" -w /src "$IMAGE" bash -c '
  set -euo pipefail
  SDK=/opt/android-sdk
  NDK=$SDK/ndk/26.1.10909125
  TC=$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin
  mkdir -p dist/mobile
  build_abi() {
    local triple=$1 abi=$2 clang=$3 upper
    upper=$(echo "$triple" | tr "a-z-" "A-Z_")
    echo ">> rust ffi $triple"
    env CARGO_TARGET_DIR=/tmp/android-target "CC_$upper=$TC/$clang" "CXX_${upper}=$TC/${clang}++" \
        "AR_$upper=$TC/llvm-ar" "CARGO_TARGET_${upper}_LINKER=$TC/$clang" \
        cargo build --release -p sglink-ffi --target "$triple" >/tmp/ffi-$abi.log 2>&1
    echo ">> jni $abi"
    "$TC/${clang}++" -shared -fPIC -std=c++17 -O2 \
      -I crates/platform/sglink-ffi/include -I bindings/android/jni \
      -o /tmp/libsglink_jni-$abi.so bindings/android/jni/sglink_jni.cpp \
      /tmp/android-target/$triple/release/libsglink_ffi.a -llog -landroid -lc++_shared
    cp "$NDK/toolchains/llvm/prebuilt/linux-x86_64/sysroot/usr/lib/$triple/libc++_shared.so" /tmp/libcxx-$abi.so
  }
  build_abi aarch64-linux-android arm64-v8a aarch64-linux-android24-clang
  build_abi x86_64-linux-android x86_64 x86_64-linux-android24-clang

  echo ">> package apk"
  STAGE=$(mktemp -d)
  mkdir -p "$STAGE/classes" "$STAGE/lib/arm64-v8a" "$STAGE/lib/x86_64"
  javac -source 17 -target 17 -classpath "$SDK/platforms/android-34/android.jar" -d "$STAGE/classes" \
    $(find apps/android-shell/src -name "*.java") 2>/dev/null
  "$SDK/build-tools/34.0.0/d8" --lib "$SDK/platforms/android-34/android.jar" --min-api 24 \
    --output "$STAGE" --release $(find "$STAGE/classes" -name "*.class") 2>/dev/null
  cp /tmp/libsglink_jni-arm64-v8a.so "$STAGE/lib/arm64-v8a/libsglink_jni.so"
  cp /tmp/libsglink_jni-x86_64.so "$STAGE/lib/x86_64/libsglink_jni.so"
  cp /tmp/libcxx-arm64-v8a.so "$STAGE/lib/arm64-v8a/libc++_shared.so"
  cp /tmp/libcxx-x86_64.so "$STAGE/lib/x86_64/libc++_shared.so"
  "$SDK/build-tools/34.0.0/aapt2" link -o "$STAGE/base.apk" -I "$SDK/platforms/android-34/android.jar" \
    --manifest apps/android-shell/AndroidManifest.xml --min-sdk-version 24 --target-sdk-version 34
  cd "$STAGE" && unzip -oq base.apk && rm base.apk
  zip -q -X -0 -r raw.apk resources.arsc
  zip -q -X -r raw.apk AndroidManifest.xml classes.dex lib
  "$SDK/build-tools/34.0.0/zipalign" -f -p 4 raw.apk aligned.apk
  # 容器内用临时 debug keystore 签名
  keytool -genkeypair -keystore /tmp/debug.keystore -storepass android -keypass android \
    -alias androiddebugkey -dname "CN=Android Debug,O=Android,C=US" -keyalg RSA -keysize 2048 -validity 10000 >/dev/null 2>&1
  "$SDK/build-tools/34.0.0/apksigner" sign --ks /tmp/debug.keystore --ks-pass pass:android \
    --key-pass pass:android --ks-key-alias androiddebugkey --out dist/mobile/sglink-android-docker.apk aligned.apk
  echo ">> APK: dist/mobile/sglink-android-docker.apk"
'
ls -lh "$ROOT/dist/mobile/sglink-android-docker.apk"
