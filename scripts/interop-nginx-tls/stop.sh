#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Stop a run left behind with KEEP=1 (container sglink-nginx-tls + the
# sglink-server pid recorded in $SGLINK_NGINX_DIR/sglink-server.pid).
# Only touches resources whose pid file / container name belong to this test;
# never kills sglink-server processes started by anything else.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
WORK_DIR="${SGLINK_NGINX_DIR:-/tmp/sglink-nginx-tls}"
CONTAINER="${SGLINK_NGINX_CONTAINER:-sglink-nginx-tls}"
TLS_PORT="${TLS_PORT:-9443}"
WEB_TLS_PORT="${WEB_TLS_PORT:-9444}"

if docker inspect "$CONTAINER" >/dev/null 2>&1; then
  docker rm -f "$CONTAINER" >/dev/null && echo "removed container $CONTAINER"
else
  echo "no container $CONTAINER"
fi

if [ -f "$WORK_DIR/sglink-server.pid" ]; then
  pid="$(cat "$WORK_DIR/sglink-server.pid" 2>/dev/null || true)"
  if [ -n "$pid" ] && ps -p "$pid" -o command= 2>/dev/null | grep -q -- 'sglink-server --role all --bind-signal 127.0.0.1:9585'; then
    kill "$pid" && echo "stopped sglink-server pid $pid"
  else
    echo "pid $pid is not our sglink-server (already gone or reused)"
  fi
  rm -f "$WORK_DIR/sglink-server.pid"
fi

listen() { lsof -nP -iTCP:"$1" -sTCP:LISTEN 2>/dev/null | tail -n +2 || true; }
for p in "$TLS_PORT" "$WEB_TLS_PORT" 9585 9588 9589; do
  if [ -n "$(listen "$p")" ]; then
    echo "port $p still has a listener (not ours?):"; listen "$p"
  else
    echo "port $p: free"
  fi
done
rm -f "$WORK_DIR/turn-secret.txt"
exit 0
