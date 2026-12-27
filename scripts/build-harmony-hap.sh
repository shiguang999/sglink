#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# 构建 SgLink 鸿蒙 HAP（无需打开 DevEco IDE，用其自带 hvigor/node/jbr/SDK）
#
# 依赖：
#   - DevEco Studio（~/Applications/DevEco-Studio.app，含 hvigor 6.x / HarmonyOS 26.0.1 SDK / jbr）
#   - crates/platform/sglink-napi 已交叉编译为 aarch64-unknown-linux-ohos（见 bindings/harmony/build.sh）
#
# 产物：bindings/harmony/app/entry/build/default/outputs/default/*.hap（未签名）
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DC="${DEVECO_HOME:-$HOME/Applications/DevEco-Studio.app/Contents}"
[ -d "$DC/tools/hvigor" ] || { echo "DevEco Studio not found at $DC" >&2; exit 2; }

export DEVECO_HOME="$DC"
export NODE_HOME="$DC/tools/node"
export OHOS_SDK_HOME="$DC/sdk/default"
export DEVECO_SDK_HOME="$DC/sdk"
export JAVA_HOME="$DC/jbr/Contents/Home"
export PATH="$NODE_HOME/bin:$JAVA_HOME/bin:$HOME/.cargo/bin:$PATH"

# 1) NAPI 交叉编译（缺失时）
NAPI="$ROOT/target/aarch64-unknown-linux-ohos/release/libsglink_napi.so"
if [ ! -f "$NAPI" ]; then
  echo ">> building NAPI for aarch64-unknown-linux-ohos"
  OHOS_SDK_NATIVE="${OHOS_SDK_NATIVE:-/tmp/ohos-sdk/native/native}" \
    "$ROOT/bindings/harmony/build.sh"
fi

# 2) 预编译库放入 module 的 libs
mkdir -p "$ROOT/bindings/harmony/app/entry/src/main/libs/arm64-v8a"
cp -f "$NAPI" "$ROOT/bindings/harmony/app/entry/src/main/libs/arm64-v8a/"

# 3) hvigor 打包
cd "$ROOT/bindings/harmony/app"
rm -rf entry/build entry/.cxx
node "$DC/tools/hvigor/bin/hvigorw.js" --mode module -p product=default \
  -p module=entry@default assembleHap --no-daemon
HAP=$(find entry/build/default/outputs -name "*.hap" | head -1)
echo ">> HAP: $ROOT/bindings/harmony/app/$HAP"
unzip -l "$HAP" | grep -E '\.so|total' || true
