#!/usr/bin/env bash
# 在 iOS 模拟器运行 SgLink Demo（需先在宿主启动 PC 监听：link_probe listen 22600）
set -euo pipefail
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
export PATH="$DEVELOPER_DIR/usr/bin:$PATH"
DEVICE="${SIM_DEVICE:-iPhone 11}"
BUNDLE=com.sglink.ios.demo
xcrun simctl boot "$DEVICE" 2>/dev/null || true
xcrun simctl bootstatus "$DEVICE" -b >/dev/null
[ -d /tmp/SgLinkDemo.app ] || "$(dirname "${BASH_SOURCE[0]}")/build-app.sh"
xcrun simctl install booted /tmp/SgLinkDemo.app
xcrun simctl launch --console-pty booted "$BUNDLE"
