#!/bin/bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# 在 sglink-host 容器内运行 SgLink 主机（Xvfb 虚拟桌面 + 无头控制台）
set -u
SLINT_LIB=$(dirname "$(ls /data/.xmake/packages/s/slint/*/*/lib/libslint_cpp.so 2>/dev/null | head -1)")
export LD_LIBRARY_PATH="${SLINT_LIB:-/opt}${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
export DISPLAY=:99

pkill -x crossdesk 2>/dev/null
sleep 2
rm -f /tmp/host-in2; mkfifo /tmp/host-in2
( sleep 100000 > /tmp/host-in2 2>/dev/null ) &
exec /opt/crossdesk --headless-display :99 < /tmp/host-in2 >> /tmp/host2.log 2>&1
