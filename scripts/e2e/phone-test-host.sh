#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# 真机测试用 PC 端：在 macOS 上起 SgLink 协议监听（与 PC 客户端同一 Rust 核心）
#
# 手机与 Mac 同一 Wi-Fi 时，手机 App 里填本机局域网 IP + 端口（默认 19222）即可。
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
PORT="${1:-19222}"
SAVE_DIR="${2:-/tmp/sglink-phone-recv}"
PROBE="$ROOT/dist/mobile/link_probe-macos"

if [ ! -x "$PROBE" ]; then
  echo ">> building macOS link_probe"
  CARGO_HOME="${CARGO_HOME:-/tmp/cargo-home}" CARGO_TARGET_DIR=/tmp/sglink-mac-target \
    PATH="$HOME/.cargo/bin:$PATH" \
    cargo build --release -p sglink-cli --example link_probe >/tmp/probe-build.log 2>&1
  mkdir -p "$ROOT/dist/mobile"
  cp /tmp/sglink-mac-target/release/examples/link_probe "$PROBE"
fi

LAN_IP=$(ipconfig getifaddr en0 2>/dev/null || ipconfig getifaddr en1 2>/dev/null || echo 127.0.0.1)
mkdir -p "$SAVE_DIR"
echo "=================================================="
echo " 手机 App 里填: PC IP = $LAN_IP , 端口 = $PORT"
echo " 保存目录: $SAVE_DIR"
echo "=================================================="
# 每次连接结束后自动重启监听，方便手机反复测试
while true; do
  "$PROBE" listen "$PORT" "$SAVE_DIR" || true
  echo "---- listener restarted (Ctrl+C to stop) ----"
  sleep 1
done
