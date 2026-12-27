#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# SgLink WP7x: real nginx TLS-terminating reverse proxy in front of a host
# sglink-server, exercised by (A) Rust FlowClient over wss/https and (B) the
# web-v7 page in headless Chrome over https/wss.
#
# Topology:
#   host sglink-server (plaintext): 127.0.0.1:9585 signal/relay/api, 127.0.0.1:9588 admin, 127.0.0.1:9589 web
#   Docker nginx:alpine (cert+conf generated into $WORK_DIR):
#     host 127.0.0.1:9443 -> container 443  (this server: /ws /relay /api/ /health -> host.docker.internal:9585)
#     host 127.0.0.1:9444 -> container 8443 (web server: -> host.docker.internal:9589 ; web-v7 page)
#   Chrome (headless, --ignore-certificate-errors) -> https://127.0.0.1:9444/app
#     with ?server=https://127.0.0.1:9443&l3=1  (https page => https/wss; L3 forced)
#
# Usage:
#   scripts/interop-nginx-tls/run.sh [all|rust|setup]
#   scripts/interop-nginx-tls/run.sh chrome     # expects `setup` + a Chrome driver (see README)
#   KEEP=1 scripts/interop-nginx-tls/run.sh all # keep container + server for debugging
#
# Env overrides: SGLINK_NGINX_DIR (default /tmp/sglink-nginx-tls), SGLINK_NGINX_CONTAINER
#   (default sglink-nginx-tls), SGLINK_NGINX_IMAGE (default nginx:alpine),
#   TLS_PORT (9443), WEB_TLS_PORT (9444), SERVER_BIN (target/debug/sglink-server).
#
# Cleanup: on exit stops the server it started (pid file), removes the
# container it created, and writes listeners-after.txt. Never touches existing
# services (3480 turnserver, sglink_relay, 9585, other containers).

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
WORK_DIR="${SGLINK_NGINX_DIR:-/tmp/sglink-nginx-tls}"
CONTAINER="${SGLINK_NGINX_CONTAINER:-sglink-nginx-tls}"
NGINX_IMAGE="${SGLINK_NGINX_IMAGE:-nginx:alpine}"
TLS_PORT="${TLS_PORT:-9443}"
WEB_TLS_PORT="${WEB_TLS_PORT:-9444}"
SERVER_BIN="${SERVER_BIN:-$ROOT/target/debug/sglink-server}"
CHROME="${CHROME:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
SCENARIO="${1:-all}"
KEEP="${KEEP:-0}"

SIGNAL_ADDR="127.0.0.1:9585"
ADMIN_ADDR="127.0.0.1:9588"
WEB_ADDR="127.0.0.1:9589"
DB_PATH="/tmp/sglink-nginx-e2e.db"
SERVER_PID_FILE="$WORK_DIR/sglink-server.pid"
CHROME_PROFILE="$WORK_DIR/chrome-profile"
TURN_SECRET_FILE="$WORK_DIR/turn-secret.txt"

export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_HOME="${CARGO_HOME:-/tmp/cargo-home}"

log() { printf '\n=== %s ===\n' "$*"; }
die() { printf 'ERROR: %s\n' "$*" >&2; exit 1; }
port_owners() { lsof -nP -iTCP:"$1" -sTCP:LISTEN 2>/dev/null | tail -n +2 || true; }

cleanup() {
  local rc=$?
  trap - EXIT
  if [ "$KEEP" = "1" ]; then
    printf '\n[interop-nginx] KEEP=1 -> container %s and server pid %s left running\n' "$CONTAINER" "$(cat "$SERVER_PID_FILE" 2>/dev/null || echo '?')"
  else
    docker rm -f "$CONTAINER" >/dev/null 2>&1 || true
    if [ -f "$SERVER_PID_FILE" ]; then
      kill "$(cat "$SERVER_PID_FILE" 2>/dev/null)" 2>/dev/null || true
      rm -f "$SERVER_PID_FILE"
    fi
    rm -f "$TURN_SECRET_FILE"
    printf '\n[interop-nginx] container %s removed, sglink-server stopped\n' "$CONTAINER"
  fi
  # A screenshot copied under docs/design/live keeps the run independent of WORK_DIR.
  if [ -f "$WORK_DIR/chrome-final.png" ]; then
    cp "$WORK_DIR/chrome-final.png" "$ROOT/docs/design/live/70-nginx-tls-web.png"
  fi
  {
    echo "# TCP listeners on test ports after cleanup ($(date -u +%Y-%m-%dT%H:%M:%SZ))"
    local busy=0 p
    for p in "$TLS_PORT" "$WEB_TLS_PORT" 9585 9588 9589; do
      if [ -n "$(port_owners "$p")" ]; then
        echo "port $p STILL LISTENING:"; port_owners "$p"; busy=1
      else
        echo "port $p: free"
      fi
    done
    [ "$busy" = "0" ] && echo "RESULT: all test ports free" || echo "RESULT: some test ports still listening"
  } > "$WORK_DIR/listeners-after.txt" 2>&1
  cat "$WORK_DIR/listeners-after.txt"
  exit "$rc"
}

# ---------------------------------------------------------------- preflight --
preflight() {
  log "preflight"
  command -v docker >/dev/null || die "docker not found"
  docker info >/dev/null 2>&1 || die "docker daemon not reachable"
  command -v openssl >/dev/null || die "openssl not found"
  command -v curl >/dev/null || die "curl not found"
  command -v lsof >/dev/null || die "lsof not found"
  [ -x "$SERVER_BIN" ] || die "sglink-server binary not found at $SERVER_BIN (cargo build -p sglink-server)"
  mkdir -p "$WORK_DIR/certs" "$WORK_DIR/nginx"
  docker rm -f "$CONTAINER" >/dev/null 2>&1 || true
  local p port
  for p in "$TLS_PORT" "$WEB_TLS_PORT" "${SIGNAL_ADDR##*:}" "${ADMIN_ADDR##*:}" "${WEB_ADDR##*:}"; do
    port="$p"
    if [ -n "$(port_owners "$port")" ]; then
      echo "TCP port $port already in use:" >&2; port_owners "$port" >&2
      die "refusing to touch existing listener on port $port; pick another port or stop that process"
    fi
  done
  docker image inspect "$NGINX_IMAGE" >/dev/null 2>&1 || die "image $NGINX_IMAGE not present (docker pull $NGINX_IMAGE)"
}

# ---------------------------------------------------------------- certs --
gen_certs() {
  local C="$WORK_DIR/certs"
  if [ -s "$C/ca.crt" ] && [ -s "$C/server.crt" ] && [ -s "$C/server.key" ]; then
    echo "reusing certs in $C"
  else
    log "generate self-signed test CA + server cert (openssl; SAN DNS:localhost, IP:127.0.0.1)"
    ( cd "$C"
      openssl req -x509 -newkey rsa:2048 -nodes -sha256 -days 30 \
        -keyout ca.key -out ca.crt -subj "/CN=SgLink Test CA" 2>/dev/null
      openssl req -newkey rsa:2048 -nodes \
        -keyout server.key -out server.csr -subj "/CN=sglink-nginx-test" 2>/dev/null
      cat > server.ext <<EXT
basicConstraints=CA:FALSE
keyUsage=digitalSignature,keyEncipherment
extendedKeyUsage=serverAuth
subjectAltName=DNS:localhost,IP:127.0.0.1
EXT
      openssl x509 -req -in server.csr -CA ca.crt -CAkey ca.key -CAcreateserial \
        -days 30 -sha256 -extfile server.ext -out server.crt 2>/dev/null
      # Unrelated self-signed cert: negative control (wrong root).
      openssl req -x509 -newkey rsa:2048 -nodes -sha256 -days 30 \
        -keyout wrong.key -out wrong.crt -subj "/CN=Unrelated Wrong Root" 2>/dev/null
    )
  fi
  chmod 600 "$C/ca.key" "$C/server.key" 2>/dev/null || true
  echo "--- openssl x509 -noout -subject -issuer -dates -ext subjectAltName -in server.crt"
  openssl x509 -in "$C/server.crt" -noout -subject -issuer -dates -ext subjectAltName | tee "$WORK_DIR/cert-server.txt"
  echo "--- verify against CA"
  openssl verify -CAfile "$C/ca.crt" "$C/server.crt" | tee "$WORK_DIR/cert-verify.txt"
}

# ---------------------------------------------------------------- server --
start_server() {
  log "start host sglink-server (plaintext) on $SIGNAL_ADDR / $ADMIN_ADDR / $WEB_ADDR"
  : > "$WORK_DIR/sglink-server.log"
  : > "$WORK_DIR/nginx-access.log"
  rm -f "$DB_PATH" "$DB_PATH-wal" "$DB_PATH-shm"
  # Shell-level TURN secret: read by the server from env only (never in argv;
  # not exported to child tools). The file is ours (umask 600) and removed on exit.
  local secret
  secret="$(openssl rand -hex 24)"
  ( umask 077; printf '%s\n' "$secret" > "$TURN_SECRET_FILE" )
  mkdir -p "$WORK_DIR/server-cwd"
  log "starting: $SERVER_BIN --role all --bind-signal $SIGNAL_ADDR --bind-admin $ADMIN_ADDR --bind-web $WEB_ADDR --db $DB_PATH"
  ( cd "$WORK_DIR/server-cwd" && exec env SGLINK_TURN_SECRET="$secret" "$SERVER_BIN" --role all \
      --bind-signal "$SIGNAL_ADDR" --bind-admin "$ADMIN_ADDR" --bind-web "$WEB_ADDR" \
      --db "$DB_PATH" --turn-urls "turn:127.0.0.1:9585?transport=udp" \
      </dev/null >>"$WORK_DIR/sglink-server.log" 2>&1 ) &
  echo $! > "$SERVER_PID_FILE"
  local i ok=0
  for i in $(seq 1 80); do
    if curl -fsS -m 1 "http://$SIGNAL_ADDR/health" >/dev/null 2>&1; then ok=1; break; fi
    if ! kill -0 "$(cat "$SERVER_PID_FILE")" 2>/dev/null; then tail -20 "$WORK_DIR/sglink-server.log" >&2 || true; die "sglink-server exited early"; fi
    sleep 0.25
  done
  [ "$ok" = 1 ] || die "sglink-server not healthy on http://$SIGNAL_ADDR/health"
  curl -fsS -m 2 "http://$SIGNAL_ADDR/health" > "$WORK_DIR/server-health-http.json" || true
  echo "server pid $(cat "$SERVER_PID_FILE"), /health: $(cat "$WORK_DIR/server-health-http.json")"
}

# ---------------------------------------------------------------- nginx --
write_nginx_conf() {
  local conf="$WORK_DIR/nginx/sglink-nginx-tls.conf"
  cat > "$conf" <<'NGINX'
# Generated by scripts/interop-nginx-tls/run.sh — Docker interop variant of
# deploy/nginx-sglink-tls.conf. Backends are the *host* sglink-server via
# host.docker.internal (Docker Desktop for macOS), TLS + WebSocket endpoints
# mirror the production template section-for-section.
worker_processes  1;
error_log  /dev/stderr notice;
pid        /tmp/nginx.pid;

events { worker_connections 1024; }

http {
    include       /etc/nginx/mime.types;
    default_type  application/octet-stream;
    log_format interop '$remote_addr - $time_iso8601 $scheme $server_port $request_method "$request" '
                       'status=$status body_bytes=$body_bytes_sent rt=$request_time '
                       'upgrade=$http_upgrade conn=$http_connection';
    access_log    /dev/stdout interop;
    sendfile        on;
    keepalive_timeout  65;
    map $http_upgrade $connection_upgrade { default upgrade; '' close; }

    # API + signaling + relay (host port 9443 -> container 443)
    server {
        listen 443 ssl;
        server_name _;
        ssl_certificate     /etc/nginx/tls/server.crt;
        ssl_certificate_key /etc/nginx/tls/server.key;
        ssl_protocols       TLSv1.2 TLSv1.3;
        ssl_session_cache   shared:SGLINK:10m;

        location /ws {
            proxy_pass http://host.docker.internal:9585;
            proxy_http_version 1.1;
            proxy_set_header Upgrade $http_upgrade;
            proxy_set_header Connection $connection_upgrade;
            proxy_set_header Host $host;
            proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
            proxy_set_header X-Forwarded-Proto $scheme;
            proxy_read_timeout 1h;
            proxy_send_timeout 1h;
            proxy_buffering off;
        }
        location /relay {
            proxy_pass http://host.docker.internal:9585;
            proxy_http_version 1.1;
            proxy_set_header Upgrade $http_upgrade;
            proxy_set_header Connection $connection_upgrade;
            proxy_set_header Host $host;
            proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
            proxy_set_header X-Forwarded-Proto $scheme;
            proxy_read_timeout 1h;
            proxy_send_timeout 1h;
            proxy_buffering off;
            proxy_request_buffering off;
        }
        location /api/ {
            proxy_pass http://host.docker.internal:9585;
            proxy_http_version 1.1;
            proxy_set_header Host $host;
            proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
            proxy_set_header X-Forwarded-Proto $scheme;
            proxy_read_timeout 30s;
        }
        location = /health {
            proxy_pass http://host.docker.internal:9585;
            proxy_http_version 1.1;
            proxy_set_header Host $host;
            proxy_read_timeout 10s;
        }
        location / { return 404; }
    }

    # web-v7 page (host port 9444 -> container 8443)
    server {
        listen 8443 ssl;
        server_name _;
        ssl_certificate     /etc/nginx/tls/server.crt;
        ssl_certificate_key /etc/nginx/tls/server.key;
        ssl_protocols       TLSv1.2 TLSv1.3;
        location / {
            proxy_pass http://host.docker.internal:9589;
            proxy_http_version 1.1;
            proxy_set_header Host $host;
            proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
            proxy_set_header X-Forwarded-Proto $scheme;
        }
    }
}
NGINX
  echo "$conf"
}

start_nginx() {
  local conf; conf="$(write_nginx_conf)"
  log "container nginx test: nginx -t (image $NGINX_IMAGE)"
  docker run --rm --add-host host.docker.internal:host-gateway \
    -v "$WORK_DIR/nginx/sglink-nginx-tls.conf:/etc/nginx/nginx.conf:ro" \
    -v "$WORK_DIR/certs:/etc/nginx/tls:ro" \
    "$NGINX_IMAGE" nginx -t 2>&1 | tee "$WORK_DIR/nginx-test.log"
  grep -q "syntax is ok" "$WORK_DIR/nginx-test.log" || die "nginx -t failed"
  grep -q "test is successful" "$WORK_DIR/nginx-test.log" || die "nginx -t failed"

  log "start container $CONTAINER: host 127.0.0.1:$TLS_PORT->443, 127.0.0.1:$WEB_TLS_PORT->8443"
  : > "$WORK_DIR/nginx-access.log"
  docker run -d --name "$CONTAINER" \
    --add-host host.docker.internal:host-gateway \
    -p "127.0.0.1:$TLS_PORT:443" -p "127.0.0.1:$WEB_TLS_PORT:8443" \
    -v "$WORK_DIR/nginx/sglink-nginx-tls.conf:/etc/nginx/nginx.conf:ro" \
    -v "$WORK_DIR/certs:/etc/nginx/tls:ro" \
    "$NGINX_IMAGE" > "$WORK_DIR/nginx-container-id.txt"
  local i ok=0
  for i in $(seq 1 60); do
    if curl -fsS -m 2 --cacert "$WORK_DIR/certs/ca.crt" "https://127.0.0.1:$TLS_PORT/health" >/dev/null 2>&1; then ok=1; break; fi
    if [ "$(docker inspect -f '{{.State.Running}}' "$CONTAINER" 2>/dev/null)" != "true" ]; then
      docker logs "$CONTAINER" >&2 || true; die "nginx container exited early"; fi
    sleep 0.25
  done
  if [ "$ok" != 1 ]; then
    docker logs "$CONTAINER" > "$WORK_DIR/nginx-docker.log" 2>&1 || true
    tail -40 "$WORK_DIR/nginx-docker.log" >&2 || true
    die "nginx not healthy (https://127.0.0.1:$TLS_PORT/health)"
  fi
  echo "nginx up: https://127.0.0.1:$TLS_PORT (API/WS/relay), https://127.0.0.1:$WEB_TLS_PORT (web-v7)"
  echo "--- curl -v --cacert ca.crt https://127.0.0.1:$TLS_PORT/health"
  curl -sS -v --cacert "$WORK_DIR/certs/ca.crt" "https://127.0.0.1:$TLS_PORT/health" \
    -o "$WORK_DIR/curl-health-body.txt" 2> "$WORK_DIR/curl-health.log" || true
  grep -E "subject:|issuer:|SSL certificate verify|ALPN|GET /health|HTTP/1.1 200|Server: nginx|Content-Type" "$WORK_DIR/curl-health.log" \
    | tee "$WORK_DIR/curl-health-summary.txt" || true
  echo "--- curl --cacert ca.crt https://127.0.0.1:$WEB_TLS_PORT/app (head)"
  curl -sS -o /dev/null -w 'page status=%{http_code} size=%{size_download} content_type=%{content_type}\n' \
    --cacert "$WORK_DIR/certs/ca.crt" "https://127.0.0.1:$WEB_TLS_PORT/app" | tee "$WORK_DIR/curl-page.txt"
}

# ---------------------------------------------------------------- Rust (A) --
run_rust() {
  local bin="$ROOT/target/debug/examples/nginx_tls_e2e"
  if [ ! -x "$bin" ] || [ "$ROOT/packages/core/sglink-flow/examples/nginx_tls_e2e.rs" -nt "$bin" ]; then
    log "build nginx_tls_e2e example"
    ( cd "$ROOT" && cargo build -q -p sglink-flow --example nginx_tls_e2e ) 2>&1 | tee "$WORK_DIR/build-example.log"
  fi
  log "A. Rust FlowClient over real nginx (wss /ws + wss /relay + https /api/*)"
  local rc=0
  set +e
  ( cd "$ROOT" && SGLINK_TLS_EXTRA_CA="$WORK_DIR/certs/ca.crt" SGLINK_E2E_WRONG_CA="$WORK_DIR/certs/wrong.crt" \
      "$bin" --endpoint "wss://127.0.0.1:$TLS_PORT" --ca "$WORK_DIR/certs/ca.crt" \
      --timeout 20 --turn-secret-expected ) 2>&1 | tee "$WORK_DIR/rust-nginx-tls.log"
  rc=${PIPESTATUS[0]}
  set -e
  echo "[interop-nginx] rust exit=$rc"
  [ "$rc" = 0 ] || die "Rust nginx TLS e2e failed (see $WORK_DIR/rust-nginx-tls.log)"
  grep -q "^RESULT mode=NGINX-TLS ok=true" "$WORK_DIR/rust-nginx-tls.log" || die "missing RESULT line in rust log"
}

# ---------------------------------------------------------------- Chrome (B) --
# Driver: scripts/interop-nginx-tls/chrome_cdp.mjs (self-contained CDP client,
# does not touch apps/web-v7 sources). It asserts https/wss URLs, TLS object,
# wss signaling + L3 relay, WebCodecs paint, and saves screenshots.
run_chrome() {
  log "B. headless Chrome over nginx (https page -> wss /ws + wss /relay -> web_host_stream --l3-only)"
  [ -x "$CHROME" ] || die "Chrome not found at $CHROME"
  [ -x "$ROOT/target/debug/examples/web_host_stream" ] || die "web_host_stream binary missing (cargo build -p sglink-flow --example web_host_stream)"
  command -v node >/dev/null || die "node not found (Chrome CDP driver)"
  rm -rf "$CHROME_PROFILE"
  local rc=0
  set +e
  SGLINK_NGINX_DIR="$WORK_DIR" CHROME="$CHROME" TLS_PORT="$TLS_PORT" WEB_TLS_PORT="$WEB_TLS_PORT" \
    CHROME_PROFILE="$CHROME_PROFILE" CDP_PORT="${CDP_PORT:-9363}" \
    node "$ROOT/scripts/interop-nginx-tls/chrome_cdp.mjs" 2>&1 | tee "$WORK_DIR/chrome-cdp.log"
  rc=${PIPESTATUS[0]}
  set -e
  echo "[interop-nginx] chrome cdp exit=$rc"
  [ "$rc" = 0 ] || die "Chrome nginx TLS e2e failed (see $WORK_DIR/chrome-cdp.log)"
}

# ---------------------------------------------------------------- main --
case "$SCENARIO" in all|rust|chrome|setup) ;; *) die "unknown scenario '$SCENARIO' (expected all|rust|chrome|setup)" ;; esac
preflight
trap cleanup EXIT
gen_certs
start_server
start_nginx
case "$SCENARIO" in
  setup) echo "setup only — no test ran; container/server are stopped by the EXIT trap" ;;
  rust) run_rust ;;
  chrome) run_chrome ;;
  all) run_rust; run_chrome ;;
esac
log "evidence in $WORK_DIR"
ls -l "$WORK_DIR" | head -40
