#!/bin/sh
# Copy the protocol code (internal/transport, internal/dgram) from a mxpy_rd
# desktop checkout so client and server always speak the same protocol.
# Usage: scripts/sync-transport.sh /path/to/mxpy_rd
set -e
SRC=${1:?用法：scripts/sync-transport.sh <mxpy_rd 目录>}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
for d in transport dgram; do
  rm -rf "$ROOT/internal/$d"
  cp -r "$SRC/internal/$d" "$ROOT/internal/$d"
done
c=$(git -C "$SRC" rev-parse --short HEAD 2>/dev/null || echo unknown)
b=$(git -C "$SRC" branch --show-current 2>/dev/null || echo unknown)
printf '来源：mxpy_rd %s 分支，提交 %s\n同步时间：%s\n' "$b" "$c" "$(date '+%Y-%m-%d %H:%M')" > "$ROOT/internal/TRANSPORT_SOURCE"
echo "已同步 internal/transport 和 internal/dgram（mxpy_rd $b@$c）"
