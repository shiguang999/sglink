#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# 编译 Android 被控端 JNI 探针的 Java 辅助类为 DEX（产物 apps/android/host/build/android-host-probe.dex）：
#   javac（JDK，android-36 的 android.jar 作 bootclasspath）→ d8 --min-api 26 → classes.dex
# 产物由 apps/android/rust/src/android_host.rs 用 include_bytes! 内嵌（HostProbe：只做探测/Intent 构造）。
# WP10e（task-53）起 apps/android/host/src 同一源目录也由 Gradle 编进 APK 的 classes.dex（hasCode=true），
# 供 Manifest 声明的透明 Activity（AgentActivity：自己发授权 intent、在 onActivityResult 里拿
# MediaProjection 令牌 → VirtualDisplay + ImageReader 抓一帧 → files/host_frame.png）。
# 本脚本的 DEX 只含 HostProbe（InMemoryDexClassLoader 加载），不含 AgentActivity。
#
# 用法：
#   ./scripts/android-host-probe.sh            # 只编 DEX（→ apps/android/host/build/android-host-probe.dex）
#   INSTALL=1 ./scripts/android-host-probe.sh  # DEX 之后调用 scripts/build-android-rust.sh（INSTALL=1：交叉编译 + 打包 + adb 安装启动；
#                                              #   脚本会取 SDK 里最新 NDK=本机 r30）—— DEX 变化后 include_bytes! 需重编 .so
#
# 探针/授权请求：本脚本产出探针 DEX；AgentActivity 由 ./scripts/build-android-rust.sh（Gradle）打进 APK。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}"
PLATFORM="$SDK/platforms/android-36/android.jar"
BT="${ANDROID_BUILD_TOOLS:-$SDK/build-tools/36.0.0}"
SRC_DIR="$ROOT/apps/android/host/src"
BUILD="$ROOT/apps/android/host/build"
CLASSES="$BUILD/classes"
DEX_DIR="$BUILD/dex"
OUT_DEX="$BUILD/android-host-probe.dex"

if [[ -z "${JAVA_HOME:-}" || ! -x "${JAVA_HOME:-}/bin/javac" ]]; then
  for c in "$HOME/Applications/Android Studio.app/Contents/jbr/Contents/Home" \
           "/Applications/Android Studio.app/Contents/jbr/Contents/Home"; do
    if [[ -x "$c/bin/javac" ]]; then JAVA_HOME="$c"; break; fi
  done
fi
[[ -x "${JAVA_HOME:-}/bin/javac" ]] || { echo "!! 找不到 javac（设置 JAVA_HOME）" >&2; exit 1; }
[[ -f "$PLATFORM" ]] || { echo "!! 找不到 android.jar：$PLATFORM" >&2; exit 1; }
[[ -x "$BT/d8" ]] || { echo "!! 找不到 d8：$BT/d8" >&2; exit 1; }

rm -rf "$CLASSES" "$DEX_DIR"
mkdir -p "$CLASSES" "$DEX_DIR"

echo ">> [1/2] javac → classes（HostProbe + AgentActivity + CaptureService：整体 javac 检查源码；探针 DEX 只收 HostProbe，HostAgent 由 Gradle 打进 APK）"
"$JAVA_HOME/bin/javac" --release 11 -cp "$PLATFORM" -d "$CLASSES" \
  "$SRC_DIR/com/sglink/hostprobe/HostProbe.java" "$SRC_DIR/com/sglink/hostprobe/AgentActivity.java" "$SRC_DIR/com/sglink/hostprobe/CaptureService.java"

echo ">> [2/2] d8 --min-api 26 → $OUT_DEX"
JAVA_HOME="$JAVA_HOME" "$BT/d8" --min-api 26 --output "$DEX_DIR" \
  "$CLASSES/com/sglink/hostprobe/HostProbe.class" >/dev/null 2>&1 \
  || JAVA_HOME="$JAVA_HOME" "$BT/d8" --min-api 26 --output "$DEX_DIR" \
       "$CLASSES/com/sglink/hostprobe/HostProbe.class"
cp "$DEX_DIR/classes.dex" "$OUT_DEX"
ls -lh "$OUT_DEX"

if [[ "${INSTALL:-0}" == "1" ]]; then
  echo ">> 全量构建（Rust + Gradle）并安装"
  INSTALL=1 "$ROOT/scripts/build-android-rust.sh"
fi
