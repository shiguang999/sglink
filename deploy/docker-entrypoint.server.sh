#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# sglink-server 容器入口：
#   1. 以 root 启动时把 /data（bind mount 常是 root:root）交给 sglink(10001)；
#   2. SGLINK_ADMIN_TOKEN 为空 → 读 /data/admin-token，没有就生成并持久化再打印；
#   3. 用 setpriv 降权到 sglink 后 exec sglink-server（保持 PID 1 信号链）。
#
# 只依赖 POSIX sh + coreutils + util-linux(setpriv)，不引入 bash。
set -eu

DATA_DIR="${SGLINK_DATA_DIR:-/data}"
TOKEN_FILE="$DATA_DIR/admin-token"

log() { printf '[sglink-entrypoint] %s\n' "$*"; }

# --- 卷属主 ---------------------------------------------------------------
if [ "$(id -u)" = "0" ]; then
    mkdir -p "$DATA_DIR"
    # bind mount 的目录属主可能是宿主 root；递归改属主只做一次很便宜（库里只有几个文件）。
    chown -R 10001:10001 "$DATA_DIR" 2>/dev/null || log "WARN: 无法 chown $DATA_DIR（只读挂载？），继续尝试以 sglink 运行"
    # /certs 只读挂载时 chown 必然失败，忽略即可。
    if [ -d /certs ]; then chown -R 10001:10001 /certs 2>/dev/null || true; fi
fi

# --- 管理台 token ---------------------------------------------------------
# 代码事实：SGLINK_ADMIN_TOKEN 未设置/为空 → /api/admin/* 返回 503 admin_disabled，
# 但管理台 HTML 仍然可打开。为了让 compose 开箱可用，这里生成一个随机 token 并持久化。
if [ -z "${SGLINK_ADMIN_TOKEN:-}" ]; then
    if [ -s "$TOKEN_FILE" ]; then
        SGLINK_ADMIN_TOKEN="$(cat "$TOKEN_FILE")"
        log "admin token 来自 $TOKEN_FILE（持久化，重启不变）"
    else
        SGLINK_ADMIN_TOKEN="$(head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n')"
        ( umask 077; printf '%s\n' "$SGLINK_ADMIN_TOKEN" > "$TOKEN_FILE" ) 2>/dev/null \
            || log "WARN: 无法写入 $TOKEN_FILE（只读挂载？），本次 token 重启后失效"
        log "已生成随机 admin token 并写入 $TOKEN_FILE"
    fi
    export SGLINK_ADMIN_TOKEN
    # 打印到容器日志，方便第一次登录 9588 管理台；只在未显式配置时打印。
    log "SGLINK_ADMIN_TOKEN=$SGLINK_ADMIN_TOKEN"
fi

if [ -z "${SGLINK_TURN_SECRET:-}" ]; then
    log "SGLINK_TURN_SECRET 未设置 → /api/turn-credentials 将返回 503 turn_disabled（L4 TURN 不可用）"
fi

# --- 降权 ------------------------------------------------------------------
if [ "$(id -u)" = "0" ]; then
    exec setpriv --reuid=10001 --regid=10001 --init-groups --inh-caps=-all \
        /usr/local/bin/sglink-server "$@"
fi

exec /usr/local/bin/sglink-server "$@"
