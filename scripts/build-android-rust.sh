#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# SgLink Android（Rust + Slint）一键构建：
#   1. NDK clang 交叉编译 apps/android/rust 的 cdylib（libsglink_android.so）
#   2. 把 .so 拷贝到 Gradle 工程的 src/main/jniLibs/<abi>/
#   3. ./gradlew assembleDebug（或 GRADLE_TASK）产出 APK
#
# 用法：
#   ./scripts/build-android-rust.sh                 # 默认 x86_64（本机模拟器）
#   ./scripts/build-android-rust.sh arm64-v8a       # 真机
#   ./scripts/build-android-rust.sh all             # x86_64 + arm64-v8a
#   INSTALL=1 ./scripts/build-android-rust.sh       # 额外 adb install -r + 启动
#
# 环境变量（可选）：
#   ANDROID_HOME / ANDROID_SDK_ROOT   SDK 根目录（默认 ~/Library/Android/sdk）
#   ANDROID_NDK_HOME                  NDK（默认 SDK/ndk 下最新版本）
#   JAVA_HOME                         JDK（默认 Android Studio 自带 JBR）
#   CARGO_HOME                        默认 /tmp/cargo-home（若存在），否则 ~/.cargo
#   CARGO_TARGET_DIR                  默认 apps/android/rust/target（与根 workspace 的 target 隔离）
#   GRADLE_TASK                       默认 assembleDebug
#   FORCE_SKIA_BUILD=1                让 skia-bindings 从源码编译 Skia（慢；NDK 过旧时用）
#
# 依赖：rustup target {x86_64,aarch64}-linux-android、Android SDK platform 36 / build-tools、
#       NDK（本机验证 28.2.13676358）、Android Studio JBR、Gradle 9.9.0（wrapper 缓存）。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ABI_ARG="${1:-x86_64}"
SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}"
GRADLE_PROJECT="$ROOT/apps/android/gradle"
CRATE_MANIFEST="$ROOT/apps/android/rust/Cargo.toml"
GRADLE_TASK="${GRADLE_TASK:-assembleDebug}"

if [[ "$ABI_ARG" == "all" ]]; then
  ABIS=(x86_64 arm64-v8a)
else
  ABIS=("$ABI_ARG")
fi

# ---- 定位 NDK ----
if [[ -z "${ANDROID_NDK_HOME:-}" ]]; then
  if [[ -n "${ANDROID_NDK_ROOT:-}" ]]; then
    ANDROID_NDK_HOME="$ANDROID_NDK_ROOT"
  else
    ANDROID_NDK_HOME="$(ls -d "$SDK"/ndk/* 2>/dev/null | sort -V | tail -1)"
  fi
fi
if [[ -z "${ANDROID_NDK_HOME:-}" || ! -d "$ANDROID_NDK_HOME" ]]; then
  echo "!! 找不到 Android NDK（ANDROID_NDK_HOME=$ANDROID_NDK_HOME）" >&2
  exit 1
fi
export ANDROID_NDK_HOME ANDROID_NDK_ROOT="$ANDROID_NDK_HOME" ANDROID_HOME="$SDK"
export ANDROID_SDK_ROOT="$SDK"

# ---- 定位 JDK（Slint 的 android-build 编译 Java 辅助 DEX 时需要 javac；Gradle 需要 java）----
if [[ -z "${JAVA_HOME:-}" || ! -x "${JAVA_HOME:-}/bin/java" ]]; then
  for candidate in \
    "$HOME/Applications/Android Studio.app/Contents/jbr/Contents/Home" \
    "/Applications/Android Studio.app/Contents/jbr/Contents/Home" \
    "/Library/Java/JavaVirtualMachines/jbr-17.jdk/Contents/Home"; do
    if [[ -x "$candidate/bin/java" ]]; then
      JAVA_HOME="$candidate"
      break
    fi
  done
fi
if [[ -z "${JAVA_HOME:-}" || ! -x "${JAVA_HOME:-}/bin/java" ]]; then
  echo "!! 找不到 JDK：请设置 JAVA_HOME（可用 Android Studio 的 JBR）" >&2
  exit 1
fi
export JAVA_HOME
export PATH="$HOME/.cargo/bin:$JAVA_HOME/bin:$SDK/platform-tools:$PATH"
export CARGO_HOME="${CARGO_HOME:-$( [[ -d /tmp/cargo-home ]] && echo /tmp/cargo-home || echo "$HOME/.cargo" )}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/apps/android/rust/target}"
# 注意：不能把它设成空字符串——skia-bindings 只看变量是否存在，空值也会强制从源码编译 Skia。
if [[ -n "${FORCE_SKIA_BUILD:-}" ]]; then export FORCE_SKIA_BUILD; fi
# skia-bindings 的 NDK 环境变量有两种命名，都导出以兼容（真实源码构建时才用到）。
export ANDROID_NDK="$ANDROID_NDK_HOME"

TC="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/$(uname -s | tr '[:upper:]' '[:lower:]')-x86_64/bin"
[[ -d "$TC" ]] || TC="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/darwin-x86_64/bin"
API_LEVEL="${ANDROID_API_LEVEL:-26}"

echo ">> SDK=$SDK"
echo ">> NDK=$ANDROID_NDK_HOME"
echo ">> JAVA_HOME=$JAVA_HOME"
echo ">> CARGO_TARGET_DIR=$CARGO_TARGET_DIR"

for ABI in "${ABIS[@]}"; do
  case "$ABI" in
    x86_64)    TARGET=x86_64-linux-android;  CLANG=x86_64-linux-android${API_LEVEL}-clang;;
    arm64-v8a) TARGET=aarch64-linux-android; CLANG=aarch64-linux-android${API_LEVEL}-clang;;
    *) echo "!! 不支持的 ABI: $ABI（可选 x86_64 / arm64-v8a / all）" >&2; exit 2;;
  esac
  UPPER="$(echo "$TARGET" | tr 'a-z-' 'A-Z_')"

  if command -v rustup >/dev/null 2>&1 && ! rustup target list --installed 2>/dev/null | grep -qx "$TARGET"; then
    echo "!! 缺少 Rust target $TARGET：rustup target add $TARGET" >&2
    exit 1
  fi

  echo ">> [1/3] cargo build --target $TARGET --release（$ABI）"
  export "CC_${UPPER}=$TC/$CLANG"
  export "CXX_${UPPER}=$TC/${CLANG}++"
  export "AR_${UPPER}=$TC/llvm-ar"
  export "RANLIB_${UPPER}=$TC/llvm-ranlib"
  export "CARGO_TARGET_${UPPER}_LINKER=$TC/$CLANG"
  # cc-rs（ring / aws-lc 等 C 依赖的 build.rs）按「target triple 小写 + 下划线」查找
  # CC_<triple> / CXX_<triple> / AR_<triple>：x86_64-linux-android → CC_x86_64_linux_android。
  # 只导出大写版本会被 cc-rs 忽略（报 `failed to find tool "x86_64-linux-android-clang"`），
  # 所以大小写两套都导出；cargo 的 link 变量仍用大写。
  LOWER="$(echo "$TARGET" | tr '-' '_')"
  export "CC_${LOWER}=$TC/$CLANG"
  export "CXX_${LOWER}=$TC/${CLANG}++"
  export "AR_${LOWER}=$TC/llvm-ar"
  export "RANLIB_${LOWER}=$TC/llvm-ranlib"

  cargo build --manifest-path "$CRATE_MANIFEST" -p sglink-android \
    --target "$TARGET" --release --lib

  echo ">> [2/3] jniLibs/$ABI"
  mkdir -p "$GRADLE_PROJECT/src/main/jniLibs/$ABI"
  cp "$CARGO_TARGET_DIR/$TARGET/release/libsglink_android.so" \
     "$GRADLE_PROJECT/src/main/jniLibs/$ABI/libsglink_android.so"
  ls -lh "$GRADLE_PROJECT/src/main/jniLibs/$ABI/libsglink_android.so"
  # C++ 运行时：openh264（C++）等静态库会引用 libc++_shared 的符号（例如
  # std::__ndk1::__hash_memory）；不打包时启动会 dlopen 失败：
  #   cannot locate symbol "_ZNSt6__ndk113__hash_memoryEPKvm"
  # 从 NDK sysroot 复制与 ABI 对应的 libc++_shared.so 到 jniLibs（随 APK 打包）。
  LIBCXX_SHARED="$TC/../sysroot/usr/lib/$TARGET/libc++_shared.so"
  if [[ -f "$LIBCXX_SHARED" ]]; then
    cp "$LIBCXX_SHARED" "$GRADLE_PROJECT/src/main/jniLibs/$ABI/libc++_shared.so"
    ls -lh "$GRADLE_PROJECT/src/main/jniLibs/$ABI/libc++_shared.so"
  else
    echo "!! 找不到 $LIBCXX_SHARED（NDK sysroot 缺 libc++_shared.so）" >&2
    exit 1
  fi
done

echo ">> [3/3] ./gradlew $GRADLE_TASK"
(cd "$GRADLE_PROJECT" && ./gradlew "$GRADLE_TASK" --console=plain)

APK="$(find "$GRADLE_PROJECT/build/outputs/apk" -name '*.apk' -newer "$CRATE_MANIFEST" 2>/dev/null | sort | tail -1)"
if [[ -z "$APK" ]]; then
  APK="$(find "$GRADLE_PROJECT/build/outputs/apk" -name '*.apk' 2>/dev/null | sort | tail -1)"
fi
echo ">> APK: $APK"
if [[ -n "$APK" ]]; then
  echo ">> 包内原生库："
  unzip -l "$APK" | grep -E 'lib/.*\.so' || true
fi

if [[ "${INSTALL:-0}" == "1" ]]; then
  ADB="${ADB:-$SDK/platform-tools/adb}"
  echo ">> adb install -r"
  "$ADB" install -r "$APK"
  "$ADB" shell am start -n com.sglink.android/android.app.NativeActivity
fi
