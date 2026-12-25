#!/bin/bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# SgLink 信令链路分层诊断：从源站 → 反代 → CDN/公网，逐层定位 WebSocket 是否可用。
#
# 用法：
#   ./scripts/verify-signaling.sh https://192.168.1.238:9090          # 源站（自签需 -k）
#   ./scripts/verify-signaling.sh https://sglink.jdouzi.net           # 经 EO/nginx
#   ./scripts/verify-signaling.sh http://127.0.0.1:9090 --insecure    # 本机 nginx http 入口
#
# 退出码：0 全部通过；1 有层失败
set -u
URL="${1:-https://sglink.jdouzi.net}"
INSECURE=0
[ "${2:-}" = "--insecure" ] && INSECURE=1
CURL_OPTS="-s --max-time 10"
[ "$INSECURE" = "1" ] && CURL_OPTS="$CURL_OPTS -k"

curl_get() { curl $CURL_OPTS "$@"; }

HOST=$(echo "$URL" | sed -E 's#^https?://##; s#/.*$##')
BASE="${URL%/}"
fail=0

hr() { printf '%s\n' "------------------------------------------------------------"; }
ok()   { printf '  \033[32m✓\033[0m %s\n' "$1"; }
bad()  { printf '  \033[31m✗\033[0m %s\n' "$1"; fail=1; }

hr; echo "目标: $BASE (host=$HOST)"; hr

HP="${HOST%%:*}"; PORT="${HOST##*:}"
[ "$HP" = "$HOST" ] && PORT=443

# 1) DNS
IP=$(getent hosts "${HOST%%:*}" 2>/dev/null | awk '{print $1}' | head -1)
[ -z "$IP" ] && IP=$(dig +short "${HOST%%:*}" 2>/dev/null | tail -1)
case "$HP" in
  127.0.0.1|localhost|"") ok "DNS: 本机地址，跳过解析" ;;
  *) if [ -n "$IP" ]; then ok "DNS: $HOST -> $IP"; else bad "DNS 解析失败"; fi ;;
esac

# 2) TCP 连通
if command -v nc >/dev/null 2>&1; then
  nc -z -w 5 "$HP" "$PORT" >/dev/null 2>&1 && ok "TCP $HP:$PORT 可连接" || bad "TCP $HP:$PORT 连不上（防火墙/端口映射）"
fi

# 3) /stats（普通 HTTPS）
CODE=$(curl_get -o /tmp/sglink_stats.$$ -w '%{http_code}' "$BASE/stats")
if [ "$CODE" = "200" ]; then ok "GET /stats -> 200（HTTP 层通）"; else bad "GET /stats -> $CODE"; fi
grep -q online_device_count /tmp/sglink_stats.$$ 2>/dev/null && ok "  /stats 返回合法 JSON"

# 4) /admin
CODE=$(curl_get -o /dev/null -w '%{http_code}' "$BASE/admin")
[ "$CODE" = "200" ] && ok "GET /admin -> 200" || bad "GET /admin -> $CODE"

# 5) WebSocket 升级（关键：客户端连的是根路径 /）
KEY=$(openssl rand -base64 16 | tr -d '\n')
WS=$(curl_get -i -N --http1.1 \
  -H "Connection: Upgrade" -H "Upgrade: websocket" \
  -H "Sec-WebSocket-Version: 13" -H "Sec-WebSocket-Key: $KEY" \
  "$BASE/" 2>&1 | head -1)
case "$WS" in
  *101*) ok "WebSocket / -> 101 Switching Protocols（信令通）" ;;
  *404*) bad "WebSocket / -> 404（反代/CDN 没转发 Upgrade，或路径被别的 location 抢了）" ;;
  *400*) bad "WebSocket / -> 400（HTTP 版本或头被改写，检查 proxy_http_version 1.1）" ;;
  *502*|*503*) bad "WebSocket / -> $WS（上游不可达或证书校验失败，检查 proxy_ssl_verify off）" ;;
  "") bad "WebSocket / -> 无响应（连接被重置）" ;;
  *) bad "WebSocket / -> $WS" ;;
esac

rm -f /tmp/sglink_stats.$$
hr
if [ "$fail" = "0" ]; then echo "结论：全部通过，客户端可用 wss://$HOST/"; else echo "结论：存在失败层，见上面 ✗ 项"; fi
exit $fail
