#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# 启动第二个虚拟被控设备（容器 sglink-test）用于多设备端到端验证。
# 前提：容器已存在（首次创建见 docs/构建指南.md），镜像含 Xvfb/openbox。
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
CONTAINER="${CONTAINER:-sglink-test}"

docker start "$CONTAINER" >/dev/null 2>&1 || true

docker exec "$CONTAINER" bash -c '
  export DISPLAY=:99
  rm -f /tmp/.X99-lock /tmp/.X11-unix/X99
  pgrep -x Xvfb >/dev/null || (nohup Xvfb :99 -screen 0 1280x800x24 +extension GLX +render -nolisten tcp >/tmp/xvfb.log 2>&1 &)
  sleep 2
  pgrep -x openbox >/dev/null || (nohup openbox >/tmp/openbox-run.log 2>&1 &)
  sleep 1
'

docker cp "$ROOT/client/build/linux/x86_64/release/crossdesk" "$CONTAINER:/opt/crossdesk"
docker cp "$ROOT/target/release/libsglink_ffi.so" "$CONTAINER:/opt/libsglink_ffi.so"
docker exec "$CONTAINER" bash -c 'chmod +x /opt/crossdesk'
docker exec -d "$CONTAINER" bash /tmp/run-host.sh
sleep 18

docker exec "$CONTAINER" bash -c 'timeout 3 sh -c "echo status > /tmp/host-in2" 2>/dev/null; sleep 2; tail -4 /tmp/host2.log'
