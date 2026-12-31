#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# sglink-server 容器入口（v0.6.0 起同一个容器里同时跑 sglink-server + coturn）：
#   1. 以 root 启动时把 /data（bind mount 常是 root:root）交给 sglink(10001)；
#   2. SGLINK_ADMIN_TOKEN 为空 → 读 /data/admin-token，没有就生成并持久化再打印；
#   3. SGLINK_TURN_SECRET + SGLINK_TURN_EXTERNAL_IP 都非空 → 后台启动 coturn
#      （STUN + TURN，multiplex-peer：9585/UDP 控制 + 9586/UDP 中继；参数与旧
#      deploy/coturn/compose.coturn.yaml 的 multiplex profile 逐项一致）；
#   4. 降权到 sglink(10001) 后台启动 sglink-server，本脚本留在前台当 supervisor：
#      tini（PID 1）转发的 TERM/INT → 同时停 coturn + sglink-server；
#      任一子进程意外退出 → 停掉另一个并以非 0 退出（restart 策略重启整个容器）。
#
# 只依赖 POSIX sh + coreutils + util-linux(setpriv) + coturn(turnserver)，不引入 bash。
set -eu

DATA_DIR="${SGLINK_DATA_DIR:-/data}"
TOKEN_FILE="$DATA_DIR/admin-token"
# coturn 成功启动后写这个标记；Dockerfile / compose 的 healthcheck 看到它才追加 STUN 探测。
COTURN_READY_FILE="/tmp/sglink-coturn.started"

log() { printf '[sglink-entrypoint] %s\n' "$*"; }

TURN_PID=""
SERVER_PID=""
SHUTTING_DOWN=0

# --- 信号 / 子进程收尾 -------------------------------------------------------
# ⚠️ 这里刻意不 `exec sglink-server`：tini 只会把信号转给它的直接子进程，
#    如果 exec 掉，coturn（后台子进程）就收不到 docker stop 的 SIGINT。
#    由本脚本留在前台当 supervisor，trap 里同时停两个子进程。
stop_children() {
    if [ -n "$TURN_PID" ] && kill -0 "$TURN_PID" 2>/dev/null; then
        kill -TERM "$TURN_PID" 2>/dev/null || true
    fi
    if [ -n "$SERVER_PID" ] && kill -0 "$SERVER_PID" 2>/dev/null; then
        # sglink-server 只处理 SIGINT 做优雅退出（SIGTERM 会被直接杀）→ 统一发 INT。
        kill -INT "$SERVER_PID" 2>/dev/null || true
    fi
}

on_signal() {
    if [ "$SHUTTING_DOWN" = "0" ]; then
        SHUTTING_DOWN=1
        log "收到停止信号 → 同时停止 coturn 和 sglink-server"
    fi
    stop_children
}

trap on_signal INT TERM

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

# --- coturn（STUN + TURN，可选）--------------------------------------------
# 与 sglink-server 同容器：9585/TCP 归 sglink-server（信令/中继/API），
# coturn 只监听 UDP（--no-tcp）→ 9585/UDP 控制 + 9586/UDP 中继（multiplex-peer，单端口）。
# 参考三家（RustDesk/mxpyrd/crossdesk）：主路径是 **9585/UDP STUN 打洞（L2）+ 9585/TCP 自研中继（L3）**，
# 不需要 TURN 端口段；L4 TURN 只是可选兜底。multiplex-peer 单端口不支持「两端 relay-only」（L4 两端都是
# Relay-only 时 relay 候选相同 → 撞车），要启用 L4 才需改标准端口段（--min-port/--max-port + 路由器放行）。
rm -f "$COTURN_READY_FILE" 2>/dev/null || true

launch_coturn() {
    if [ "$(id -u)" = "0" ]; then
        exec setpriv --reuid=10001 --regid=10001 --init-groups --inh-caps=-all \
            /usr/bin/turnserver \
            --log-file=stdout \
            --cli=no \
            --no-multicast-peers \
            --fingerprint \
            --no-tls \
            --no-tcp \
            --use-auth-secret \
            --static-auth-secret="$SGLINK_TURN_SECRET" \
            --realm="$TURN_REALM" \
            --external-ip="$SGLINK_TURN_EXTERNAL_IP" \
            --listening-port=9585 \
            --multiplex-peer \
            --multiplex-peer-port=9586 \
            --relay-threads="$TURN_RELAY_THREADS" \
            --pidfile=/tmp/turnserver.pid
    fi
    exec /usr/bin/turnserver \
        --log-file=stdout \
        --cli=no \
        --no-multicast-peers \
        --fingerprint \
        --no-tls \
        --no-tcp \
        --use-auth-secret \
        --static-auth-secret="$SGLINK_TURN_SECRET" \
        --realm="$TURN_REALM" \
        --external-ip="$SGLINK_TURN_EXTERNAL_IP" \
        --listening-port=9585 \
        --multiplex-peer \
        --multiplex-peer-port=9586 \
        --relay-threads="$TURN_RELAY_THREADS" \
        --pidfile=/tmp/turnserver.pid
}

if [ -n "${SGLINK_TURN_SECRET:-}" ] && [ -n "${SGLINK_TURN_EXTERNAL_IP:-}" ]; then
    if [ ! -x /usr/bin/turnserver ]; then
        log "ERROR: 镜像里缺少 /usr/bin/turnserver（coturn 没打进镜像？）→ 退出"
        exit 1
    fi
    TURN_REALM="${SGLINK_TURN_REALM:-sglink}"
    TURN_RELAY_THREADS="${SGLINK_TURN_RELAY_THREADS:-1}"
    log "启动 coturn：9585/UDP 控制 + 9586/UDP 中继（multiplex-peer），external-ip=$SGLINK_TURN_EXTERNAL_IP realm=$TURN_REALM relay-threads=$TURN_RELAY_THREADS"
    launch_coturn &
    TURN_PID=$!
    # 等 1 秒确认没有立刻退出（参数错 / 端口被占 / 缺运行库）。失败就整体退出，不静默降级。
    sleep 1
    if ! kill -0 "$TURN_PID" 2>/dev/null; then
        wait "$TURN_PID" 2>/dev/null || true
        TURN_PID=""
        log "ERROR: coturn 启动失败（详见上方 turnserver 日志）→ 退出，让 restart 策略重试"
        exit 1
    fi
    : > "$COTURN_READY_FILE" 2>/dev/null || true
    log "coturn 已启动（pid $TURN_PID），日志与 sglink-server 一起输出到 docker logs"
elif [ -n "${SGLINK_TURN_SECRET:-}" ]; then
    log "WARN: 已设置 SGLINK_TURN_SECRET 但 SGLINK_TURN_EXTERNAL_IP 为空 → 不启动 coturn（/api/turn-credentials 仍会签发凭据，但客户端连不上）；请设置对外可达的 IP"
else
    log "SGLINK_TURN_SECRET 未设置 → 不启动 coturn，/api/turn-credentials 将返回 503 turn_disabled（L4 TURN 不可用）"
fi

# --- sglink-server（后台子进程；本脚本在前台监督）--------------------------
launch_server() {
    if [ "$(id -u)" = "0" ]; then
        exec setpriv --reuid=10001 --regid=10001 --init-groups --inh-caps=-all \
            /usr/local/bin/sglink-server "$@"
    fi
    exec /usr/local/bin/sglink-server "$@"
}

launch_server "$@" &
SERVER_PID=$!

# 等任一子进程退出（dash 没有 wait -n → 每秒轮询；sleep 被 trap 打断后照常走 trap）。
EXIT_CODE=0
while :; do
    if ! kill -0 "$SERVER_PID" 2>/dev/null; then
        wait "$SERVER_PID" 2>/dev/null || EXIT_CODE=$?
        if [ "$SHUTTING_DOWN" = "0" ]; then
            log "sglink-server 已退出（code=$EXIT_CODE）→ 停止 coturn"
        fi
        break
    fi
    if [ -n "$TURN_PID" ] && ! kill -0 "$TURN_PID" 2>/dev/null; then
        if [ "$SHUTTING_DOWN" = "0" ]; then
            log "ERROR: coturn 意外退出 → 停止 sglink-server，容器将重启"
            EXIT_CODE=1
        fi
        break
    fi
    sleep 1
done

# --- 收尾：确保另一个子进程也停掉，并等它们真正退出（tini 会收尸）----------
if [ -n "$TURN_PID" ] && kill -0 "$TURN_PID" 2>/dev/null; then
    kill -TERM "$TURN_PID" 2>/dev/null || true
fi
if kill -0 "$SERVER_PID" 2>/dev/null; then
    kill -INT "$SERVER_PID" 2>/dev/null || true
fi
if [ -n "$TURN_PID" ]; then wait "$TURN_PID" 2>/dev/null || true; fi
wait "$SERVER_PID" 2>/dev/null || true
rm -f "$COTURN_READY_FILE" 2>/dev/null || true

if [ "$SHUTTING_DOWN" = "1" ]; then
    log "coturn 与 sglink-server 已停止"
    exit 0
fi
log "容器退出（code=$EXIT_CODE）"
exit "$EXIT_CODE"
