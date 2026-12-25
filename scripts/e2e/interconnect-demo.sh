#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# PC <-> 手机 互联链路本地演示：真实 PC 客户端 + 假手机对端（Rust tcp_phone）
# 用法：./scripts/e2e/interconnect-demo.sh [秒数]
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
HOST_CONTAINER="${HOST_CONTAINER:-sglink-host}"
SECONDS_RUN="${1:-60}"
PORT="${LINK_PORT:-19176}"

echo ">> 准备产物"
docker cp "$ROOT/client/build/linux/x86_64/release/crossdesk" "$HOST_CONTAINER:/opt/crossdesk"
docker cp "$ROOT/target/release/libsglink_ffi.so" "$HOST_CONTAINER:/opt/libsglink_ffi.so"
docker cp "$ROOT/target/release/examples/tcp_phone" "$HOST_CONTAINER:/opt/tcp_phone"

echo ">> 启动假手机对端（tcp_phone，端口 $PORT）"
docker exec "$HOST_CONTAINER" bash -c "pkill -x tcp_phone 2>/dev/null || true; chmod +x /opt/tcp_phone"
docker exec -d "$HOST_CONTAINER" bash -c "/opt/tcp_phone $PORT $SECONDS_RUN > /tmp/tcp_phone.log 2>&1"
sleep 2

echo ">> 重启 PC 客户端并连接假手机（SGLINK_LINK_PEER=127.0.0.1:$PORT）"
docker exec "$HOST_CONTAINER" bash -c 'pkill -x crossdesk 2>/dev/null || true; sleep 2'
docker exec -d \
  -e SGLINK_LINK_PEER="127.0.0.1:$PORT" \
  -e SGLINK_DISCOVERY=1 \
  -e SGLINK_REQUIRE_TICKET=1 \
  -e SGLINK_CONTROL_URL=http://host.docker.internal:9191 \
  "$HOST_CONTAINER" bash /tmp/run-host-repo.sh
sleep 18

echo ">> 在 PC 侧把文本写入系统剪贴板（应自动推送到手机）"
docker exec "$HOST_CONTAINER" bash -c "export DISPLAY=:99; echo -n 'pc-clipboard-to-phone' | xclip -selection clipboard" 2>/dev/null || \
  echo "   (xclip 不可用，跳过剪贴板写入；仅展示已有事件)"

sleep 5
echo
echo "================ PC 侧日志（SgLink link / discovery） ================"
docker exec "$HOST_CONTAINER" bash -c "grep -aE 'SgLink (link|discovery)' /root/.cache/SgLink/logs/crossdesk.log | tail -12"
echo
echo "================ 假手机对端日志（收到的事件） ================"
docker exec "$HOST_CONTAINER" bash -c "cat /tmp/tcp_phone.log"
echo
echo "提示：PC 桌面可用 VNC 观看：vnc://127.0.0.1:5901（免密）"
