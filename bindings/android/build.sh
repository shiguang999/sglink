#!/usr/bin/env bash
# 构建 Android 绑定：Rust 静态库 (aarch64) + JNI 桥 -> libsglink_jni.so
#
# 用法：
#   ANDROID_NDK_HOME=/path/to/android-ndk-r26d ABIS="arm64-v8a" ./bindings/android/build.sh
# 产物：bindings/android/libs/<abi>/libsglink_jni.so
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
: "${ANDROID_NDK_HOME:?set ANDROID_NDK_HOME to an Android NDK r26+ directory}"
API="${ANDROID_API:-24}"
ABIS="${ABIS:-arm64-v8a}"

declare -A TARGET=(
  [arm64-v8a]=aarch64-linux-android
  [armeabi-v7a]=armv7a-linux-androideabi
  [x86_64]=x86_64-linux-android
)

HOST_TAG="$(ls "$ANDROID_NDK_HOME/toolchains/llvm/prebuilt" | head -1)"
TC="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/$HOST_TAG/bin"

for abi in $ABIS; do
  target="${TARGET[$abi]:?unsupported abi $abi}"
  echo ">> $abi ($target)"
  export "CC_${target//-/_}=$TC/${target}${API}-clang"
  export "CXX_${target//-/_}=$TC/${target}${API}-clang++"
  export "AR_${target//-/_}=$TC/llvm-ar"
  export "CARGO_TARGET_$(echo "$target" | tr 'a-z-' 'A-Z_')_LINKER=$TC/${target}${API}-clang"

  cargo build --release -p sglink-ffi --target "$target"
  mkdir -p "$ROOT/bindings/android/libs/$abi"
  "$TC/${target}${API}-clang++" -shared -fPIC -std=c++17 -O2 \
    -I "$ROOT/crates/platform/sglink-ffi/include" -I "$ROOT/bindings/android/jni" \
    -o "$ROOT/bindings/android/libs/$abi/libsglink_jni.so" \
    "$ROOT/bindings/android/jni/sglink_jni.cpp" \
    "$ROOT/target/$target/release/libsglink_ffi.a" -llog -landroid
  echo "   ok: bindings/android/libs/$abi/libsglink_jni.so"
done
