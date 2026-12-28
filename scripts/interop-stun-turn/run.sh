#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Real coturn <-> SgLink WebRTC stack interop (WP7o / task-23).
#
# Starts the *patched* Linux coturn (multiplex-peer same-port build, see
# deploy/coturn/) in a Docker container on temporary high ports and runs the
# sglink-flow examples against it:
#
#   19585/UDP  TURN control + STUN   (coturn instance A, listening-port)
#   19586/UDP  multiplex-peer relay  (coturn instance A, relay-threads=1)
#   19595/UDP  TURN control + STUN   (coturn instance B, second instance)
#   19596/UDP  multiplex-peer relay  (coturn instance B)
#
# Why two instances? With `--multiplex-peer` all allocations on one relay
# thread share ONE relay IP:port. Two relay-only peers on the same instance
# therefore advertise the same relayed address; coturn rejects the second
# CREATE_PERMISSION ("Peer address already used by another multiplex-peer
# allocation", 400). The two-instance run gives A and B distinct relay
# candidates and proves the webrtc-rs TURN client path end to end. The
# single-instance run is kept as an expected-failure control (see
# docs/ai/调研-真实STUN-TURN-联调.md).
#
# Requirements: Docker, cargo (Rust), openssl, lsof, an existing patched build
# at $SGLINK_COTURN_BIN (default /tmp/coturn-src/build-linux/bin), and network
# access on first run (apt-get installs coturn runtime libs inside a container;
# the result is cached in a local image).
#
# Usage:
#   scripts/interop-stun-turn/run.sh [all|stun|turn|flow]
#   KEEP=1 scripts/interop-stun-turn/run.sh all     # keep container for debugging
#
# Env overrides:
#   SGLINK_INTEROP_DIR    output dir (default /tmp/coturn-interop)
#   SGLINK_COTURN_BIN     dir with patched turnserver/turnutils_* (default /tmp/coturn-src/build-linux/bin)
#   SGLINK_COTURN_CONTAINER  container name (default sglink-coturn-interop)
#   SGLINK_COTURN_IMAGE   cached runtime image (default sglink-coturn-interop:4.19.2-runtime)
#   SGLINK_COTURN_BASE_IMAGE  base image to build it from (default debian:bookworm-slim)
#   CARGO_HOME            cargo home (default /tmp/cargo-home)
#
# Cleanup: on exit the container is removed (unless KEEP=1) and the script
# verifies 19585/19586/19595/19596 are no longer listened on. Existing services
# on 3480 / 9585 / 9586 are never touched.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
WORK_DIR="${SGLINK_INTEROP_DIR:-/tmp/coturn-interop}"
CONTAINER="${SGLINK_COTURN_CONTAINER:-sglink-coturn-interop}"
BIN_DIR="${SGLINK_COTURN_BIN:-/tmp/coturn-src/build-linux/bin}"
RUNTIME_IMAGE="${SGLINK_COTURN_IMAGE:-sglink-coturn-interop:4.19.2-runtime}"
BASE_IMAGE="${SGLINK_COTURN_BASE_IMAGE:-debian:bookworm-slim}"
KEEP="${KEEP:-0}"
SCENARIO="${1:-all}"

CTRL_A=19585
RELAY_A=19586
RELAY_A2=19587   # relay-threads=2 second port (F2 follow-up)
CTRL_B=19595
RELAY_B=19596
# Standard TURN port pool scenario uses 19586-19599 (task-27); publish the
# whole range once so pool allocations (any port in the range) are reachable
# from the host, and the 19586/19587/19595/19596 scenarios share it.
POOL_MIN=19586
POOL_MAX=19599
ALL_PORTS="$(seq 19585 19599 | tr '\n' ' ')"

export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_HOME="${CARGO_HOME:-/tmp/cargo-home}"

log() { printf '\n=== %s ===\n' "$*"; }
die() { printf 'ERROR: %s\n' "$*" >&2; exit 1; }

port_owners() {
  local p
  for p in $ALL_PORTS; do
    lsof -nP -iUDP:"$p" 2>/dev/null | tail -n +2 || true
  done
}

cleanup() {
  local rc=$?
  if [ "$KEEP" = "1" ]; then
    printf '\n[interop] KEEP=1 -> container %s left running (docker rm -f %s to stop)\n' "$CONTAINER" "$CONTAINER"
  else
    docker rm -f "$CONTAINER" >/dev/null 2>&1 || true
    printf '\n[interop] container %s removed\n' "$CONTAINER"
  fi
  {
    echo "# host UDP listeners on test ports after cleanup ($(date -u +%Y-%m-%dT%H:%M:%SZ))"
    if [ -n "$(port_owners)" ]; then
      port_owners
      echo "RESULT: STILL LISTENING"
    else
      echo "RESULT: ports $ALL_PORTS are free"
    fi
  } | tee "$WORK_DIR/ports-after.txt"
  exit "$rc"
}

# ---------------------------------------------------------------- preflight --
preflight() {
  log "preflight"
  command -v docker >/dev/null || die "docker not found"
  docker info >/dev/null 2>&1 || die "docker daemon not reachable"
  command -v openssl >/dev/null || die "openssl not found"
  command -v lsof >/dev/null || die "lsof not found"
  [ -x "$BIN_DIR/turnserver" ] || die "patched turnserver not found at $BIN_DIR/turnserver (set SGLINK_COTURN_BIN; see deploy/coturn/README.md)"
  mkdir -p "$WORK_DIR"

  # Remove a leftover test container of our own (name is fixed) before the
  # port check; never touch any other process.
  docker rm -f "$CONTAINER" >/dev/null 2>&1 || true
  if [ -n "$(port_owners)" ]; then
    echo "UDP ports $ALL_PORTS are already in use by another process:" >&2
    port_owners >&2
    die "refusing to touch them; pick different ports or stop that process"
  fi
  echo "ports $ALL_PORTS free; patched coturn binary: $BIN_DIR/turnserver (Linux ELF, runs in container)"
}

# ------------------------------------------------------- runtime image cache --
ensure_runtime_image() {
  if docker image inspect "$RUNTIME_IMAGE" >/dev/null 2>&1; then
    echo "using cached runtime image $RUNTIME_IMAGE"
    return
  fi
  log "building runtime image $RUNTIME_IMAGE from $BASE_IMAGE (apt-get install coturn runtime libs)"
  local cid
  cid="$(docker create -v "$BIN_DIR:/coturn-bin:ro" "$BASE_IMAGE" sleep infinity)"
  docker start "$cid" >/dev/null
  # The 4.19.2 Linux build needs OpenSSL 3, libmicrohttpd, the split libevent
  # runtime libs and sqlite. tcpdump/iproute2/procps are used for evidence.
  docker exec "$cid" sh -c '
    set -e
    apt-get update -qq
    DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
      libmicrohttpd12 libssl3 libevent-2.1-7 libevent-core-2.1-7 libevent-extra-2.1-7 \
      libevent-openssl-2.1-7 libevent-pthreads-2.1-7 libsqlite3-0 iproute2 tcpdump procps ca-certificates >/tmp/apt.log 2>&1
    ldd /coturn-bin/turnserver | grep "not found" && exit 1 || true
  '
  docker commit "$cid" "$RUNTIME_IMAGE" >/dev/null
  docker rm -f "$cid" >/dev/null
  echo "cached $RUNTIME_IMAGE"
}

# --------------------------------------------------------------- container --
start_container() {
  log "start container $CONTAINER (published UDP $CTRL_A and pool range $POOL_MIN-$POOL_MAX on 127.0.0.1)"
  docker run -d --name "$CONTAINER" \
    -p "127.0.0.1:$CTRL_A:$CTRL_A/udp" -p "127.0.0.1:$POOL_MIN-$POOL_MAX:$POOL_MIN-$POOL_MAX/udp" \
    -v "$BIN_DIR:/coturn-bin:ro" -v "$WORK_DIR:/interop" \
    "$RUNTIME_IMAGE" sleep infinity >/dev/null
  CIP="$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$CONTAINER")"
  [ -n "$CIP" ] || die "could not determine container IP"
  echo "$CIP" > "$WORK_DIR/container-ip.txt"
  echo "container IP: $CIP"
}

write_config() {
  local inst="$1" ctrl="$2" relay="$3" secret="$4" threads="${5:-1}" v6="${6:-0}"
  local extra_relay=""
  if [ "$v6" = "1" ]; then
    extra_relay="relay-ip=::1"
  fi
  cat > "$WORK_DIR/turnserver-$inst.conf" <<EOF
# SgLink v7 interop coturn instance $inst (generated by scripts/interop-stun-turn/run.sh)
#
# Docker Desktop on macOS: the host reaches published ports via docker-proxy,
# which DNATs to the container eth0 address. So:
#   - listening-ip=0.0.0.0  (accept control/STUN forwarded to container eth0)
#   - relay-ip=$CIP          (multiplex-peer shared socket binds container eth0; also the
#                            private side of the external mapping below)
#   - external-ip=127.0.0.1/$CIP  -> XOR-RELAYED-ADDRESS is 127.0.0.1:$relay (host loopback,
#                            reachable from the host through the published UDP port).
# Do NOT use the single-IP form "external-ip=127.0.0.1": it makes coturn map any
# peer address 127.0.0.1 back to 0.0.0.0 and reject it with 403 Forbidden IP.
listening-ip=0.0.0.0
listening-port=$ctrl
no-tcp
no-tls
fingerprint
relay-ip=$CIP
$extra_relay
external-ip=127.0.0.1/$CIP
multiplex-peer
multiplex-peer-port=$relay
relay-threads=$threads
use-auth-secret
static-auth-secret=$secret
allow-loopback-peers
realm=sglink
cli=no
simple-log
log-file=/interop/turnserver-$inst.log
verbose
EOF
}

start_turnservers() {
  local secret
  secret="$(cat "$WORK_DIR/turn-secret.txt")"
  write_config a "$CTRL_A" "$RELAY_A" "$secret" 1 0
  write_config b "$CTRL_B" "$RELAY_B" "$secret" 1 0
  cp "$WORK_DIR/turnserver-a.conf" "$WORK_DIR/turnserver.conf"
  rm -f "$WORK_DIR/turnserver-a.log" "$WORK_DIR/turnserver-b.log"
  log "start coturn A (control $CTRL_A, relay $RELAY_A) and B (control $CTRL_B, relay $RELAY_B)"
  docker exec -d "$CONTAINER" /coturn-bin/turnserver -c /interop/turnserver-a.conf
  docker exec -d "$CONTAINER" /coturn-bin/turnserver -c /interop/turnserver-b.conf

  local i ok=0
  for i in $(seq 1 40); do
    if docker exec "$CONTAINER" sh -c "ss -ulnp | grep -q ':$RELAY_A ' && ss -ulnp | grep -q ':$RELAY_B '"; then
      ok=1
      break
    fi
    sleep 0.5
  done
  [ "$ok" = "1" ] || { docker exec "$CONTAINER" sh -c 'tail -20 /interop/turnserver-a.log /interop/turnserver-b.log 2>/dev/null' >&2 || true; die "coturn did not bind relay ports in time"; }
  docker exec "$CONTAINER" sh -c "ss -ulnp | grep -E ':(19585|19586|19587|19595|19596) '" | tee "$WORK_DIR/ss.txt"
  grep -E "multiplex-peer|external|Whitelisting|UDP listener" "$WORK_DIR/turnserver-a.log" "$WORK_DIR/turnserver-b.log" | tee "$WORK_DIR/turnserver-startup.txt" || true
}

# Stop whatever turnserver is running in the container and archive the
# two-instance logs once, so later single-instance scenarios do not overwrite
# the main evidence.
stop_turnservers() {
  docker exec "$CONTAINER" sh -c 'pkill -x turnserver 2>/dev/null || true; sleep 1' || true
  if [ -f "$WORK_DIR/turnserver-a.log" ] && [ ! -f "$WORK_DIR/turnserver-a-two-instance.log" ]; then
    cp "$WORK_DIR/turnserver-a.log" "$WORK_DIR/turnserver-a-two-instance.log"
    cp "$WORK_DIR/turnserver-b.log" "$WORK_DIR/turnserver-b-two-instance.log" 2>/dev/null || true
  fi
}

# Start only instance A (single coturn): relay-threads=2 -> 19586+19587, or
# relay-threads=1 -> 19586. v6=1 also binds relay-ip=::1 (same port numbers,
# C patch) to show IPv4+IPv6 sharing each relay port.
start_single_instance() {
  local threads="${1:-1}" v6="${2:-0}" secret i ok=0
  secret="$(cat "$WORK_DIR/turn-secret.txt")"
  write_config a "$CTRL_A" "$RELAY_A" "$secret" "$threads" "$v6"
  cp "$WORK_DIR/turnserver-a.conf" "$WORK_DIR/turnserver.conf"
  rm -f "$WORK_DIR/turnserver-a.log"
  log "start single coturn A (control $CTRL_A, relay $RELAY_A..$((RELAY_A + threads - 1)), relay-threads=$threads, v6=$v6)"
  docker exec -d "$CONTAINER" /coturn-bin/turnserver -c /interop/turnserver-a.conf
  for i in $(seq 1 50); do
    if docker exec "$CONTAINER" sh -c "ss -ulnp | grep -q ':$RELAY_A '"; then
      if [ "$threads" -le 1 ] || docker exec "$CONTAINER" sh -c "ss -ulnp | grep -q ':$RELAY_A2 '"; then
        ok=1
        break
      fi
    fi
    sleep 0.5
  done
  [ "$ok" = "1" ] || { docker exec "$CONTAINER" sh -c 'tail -25 /interop/turnserver-a.log 2>/dev/null' >&2 || true; die "coturn did not bind relay ports in time"; }
  docker exec "$CONTAINER" sh -c "ss -ulnp | grep -E ':(19585|19586|19587|19595|19596) '" | tee "$WORK_DIR/ss.txt"
  grep -E "multiplex-peer|Total relay threads|UDP listener|Whitelisting" "$WORK_DIR/turnserver-a.log" | tee "$WORK_DIR/turnserver-startup.txt" || true
}

# ------------------------------------------------------------- credentials --
mint_credentials() {
  local secret expires user pass
  secret="$(cat "$WORK_DIR/turn-secret.txt")"
  expires=$(( $(date +%s) + 900 ))
  user="$expires:interop"
  pass="$(printf '%s' "$user" | openssl dgst -sha1 -hmac "$secret" -binary | base64 | tr -d '\n')"
  printf '%s\n%s\n' "$user" "$pass" > "$WORK_DIR/creds.txt"
  chmod 600 "$WORK_DIR/creds.txt"
  echo "REST credential: username=$user (password saved in creds.txt, 900s TTL)"
}

# ----------------------------------------------------------------- capture --
start_capture() {
  local name="$1" filter="$2"
  docker exec -d "$CONTAINER" sh -c "exec tcpdump -ni any -U -w /interop/$name.pcap '$filter' >/tmp/tcpdump-$name.log 2>&1"
}

stop_capture() {
  local name="$1"
  docker exec "$CONTAINER" sh -c "pkill -INT -f 'tcpdump.*$name.pcap' 2>/dev/null || true; sleep 1" || true
}

summarize_pcap() {
  local name="$1"
  {
    echo "--- $name.pcap (packet counts per UDP port) ---"
    docker exec "$CONTAINER" sh -c "
      if [ ! -f /interop/$name.pcap ]; then echo '  no pcap'; exit 0; fi
      echo \"  total packets: \$(tcpdump -nn -r /interop/$name.pcap 2>/dev/null | wc -l | tr -d ' ')\"
      for p in $ALL_PORTS; do
        echo \"  udp port \$p: \$(tcpdump -nn -r /interop/$name.pcap \"udp port \$p\" 2>/dev/null | wc -l | tr -d ' ')\"
      done
    "
  } | tee -a "$WORK_DIR/pcap-summary.txt"
}

# ---------------------------------------------------------------- examples --
run_example() {
  local name="$1"
  shift
  log "run $name"
  set +e
  ( cd "$ROOT" && cargo run -q -p sglink-flow --example interop_stun_turn -- "$@" ) 2>&1 | tee "$WORK_DIR/$name.log"
  local rc=${PIPESTATUS[0]}
  set -e
  echo "[interop] $name exit=$rc"
  return "$rc"
}

run_flow_example() {
  local name="$1"
  shift
  log "run $name"
  set +e
  ( cd "$ROOT" && cargo run -q -p sglink-flow --example interop_flow -- "$@" ) 2>&1 | tee "$WORK_DIR/$name.log"
  local rc=${PIPESTATUS[0]}
  set -e
  echo "[interop] $name exit=$rc"
  return "$rc"
}

scenario_stun() {
  : > "$WORK_DIR/pcap-summary.txt"
  start_capture stun "udp port $CTRL_A or udp port $CTRL_B"
  sleep 1
  run_example stun-run stun --stun "127.0.0.1:$CTRL_A" --timeout 20 --sdp-out "$WORK_DIR/sdp" \
    || die "L2 STUN interop failed (see $WORK_DIR/stun-run.log)"
  sleep 1
  stop_capture stun
  summarize_pcap stun
}

scenario_turn() {
  local user pass
  user="$(sed -n 1p "$WORK_DIR/creds.txt")"
  pass="$(sed -n 2p "$WORK_DIR/creds.txt")"

  # Control: both relay-only peers on the SAME multiplex-peer instance.
  # Both relayed addresses are 127.0.0.1:19586, so coturn rejects the second
  # CREATE_PERMISSION with 400 "Peer address already used by another
  # multiplex-peer allocation". Expected to FAIL; kept as evidence.
  log "L4 TURN single-instance relay-only (expected to fail: shared relay port)"
  start_capture turn-single "udp port $CTRL_A or udp port $RELAY_A"
  sleep 1
  set +e
  ( cd "$ROOT" && cargo run -q -p sglink-flow --example interop_stun_turn -- turn \
      --turn-a "turn:127.0.0.1:$CTRL_A?transport=udp" \
      --user "$user" --pass "$pass" --timeout 12 --sdp-out "$WORK_DIR/sdp-single" ) \
      2>&1 | tee "$WORK_DIR/turn-single-instance.log"
  local rc=${PIPESTATUS[0]}
  set -e
  echo "[interop] single-instance exit=$rc (expected non-zero)"
  sleep 1
  stop_capture turn-single
  summarize_pcap turn-single
  if [ "$rc" = "0" ]; then
    echo "WARNING: single-instance relay-only unexpectedly succeeded; update the findings in docs/ai/调研-真实STUN-TURN-联调.md" >&2
  fi

  # Success path: A -> instance A (19585/19586), B -> instance B (19595/19596).
  log "L4 TURN two-instance relay-only (A=19585/19586, B=19595/19596)"
  start_capture turn-two "udp port $CTRL_A or udp port $RELAY_A or udp port $CTRL_B or udp port $RELAY_B"
  sleep 1
  run_example turn-two-instance turn \
    --turn-a "turn:127.0.0.1:$CTRL_A?transport=udp" \
    --turn-b "turn:127.0.0.1:$CTRL_B?transport=udp" \
    --user "$user" --pass "$pass" --timeout 25 --sdp-out "$WORK_DIR/sdp" \
    || die "L4 TURN interop failed (see $WORK_DIR/turn-two-instance.log)"
  sleep 1
  stop_capture turn-two
  summarize_pcap turn-two
}

scenario_flow() {
  local secret
  secret="$(cat "$WORK_DIR/turn-secret.txt")"

  log "FlowClient L2 (in-process RunningServer + real STUN)"
  start_capture flow-l2 "udp port $CTRL_A or udp port $CTRL_B"
  sleep 1
  run_flow_example flow-l2 l2 --stun "127.0.0.1:$CTRL_A" --timeout 20 \
    || die "FlowClient L2 interop failed (see $WORK_DIR/flow-l2.log)"
  sleep 1
  stop_capture flow-l2
  summarize_pcap flow-l2

  log "FlowClient L4 (in-process RunningServer + /api/turn-credentials + real TURN)"
  start_capture flow-l4 "udp port $CTRL_A or udp port $RELAY_A or udp port $CTRL_B or udp port $RELAY_B"
  sleep 1
  run_flow_example flow-l4 l4 \
    --turn-url-a "turn:127.0.0.1:$CTRL_A?transport=udp" \
    --turn-url-b "turn:127.0.0.1:$CTRL_B?transport=udp" \
    --turn-secret "$secret" --timeout 25 \
    || die "FlowClient L4 interop failed (see $WORK_DIR/flow-l4.log)"
  sleep 1
  stop_capture flow-l4
  summarize_pcap flow-l4
}

# F2 follow-up (1): one multiplex-peer instance with relay-threads=2 ->
# relay ports 19586 and 19587. Two relay-only peers should land on different
# relay threads (round-robin) and get distinct relay candidates.
scenario_rt2() {
  local user pass attempt rc
  user="$(sed -n 1p "$WORK_DIR/creds.txt")"
  pass="$(sed -n 2p "$WORK_DIR/creds.txt")"
  # coturn picks the relay thread as hash_int32(client UDP source port) % relay_threads
  # (netengine.c send_socket_to_general_relay), NOT round-robin. With 2 threads two
  # clients collide on the same relay port ~half the time -> 400. Retry with a fresh
  # server until the two relay candidates differ (up to 5 attempts).
  for attempt in 1 2 3 4 5; do
    stop_turnservers
    start_single_instance 2 1
    start_capture turn-rt2 "udp port $CTRL_A or udp port $RELAY_A or udp port $RELAY_A2"
    sleep 1
    log "rt2 attempt $attempt/5: two relay-only peers on one relay-threads=2 instance"
    if run_example turn-rt2 turn \
      --turn-a "turn:127.0.0.1:$CTRL_A?transport=udp" \
      --turn-b "turn:127.0.0.1:$CTRL_A?transport=udp" \
      --user "$user" --pass "$pass" --timeout 10 --sdp-out "$WORK_DIR/sdp-rt2"; then
      rc=0
    else
      rc=$?
    fi
    sleep 1
    stop_capture turn-rt2
    summarize_pcap turn-rt2
    if grep -q "127.0.0.1 19586 typ relay" "$WORK_DIR/turn-rt2.log" \
      && grep -q "127.0.0.1 19587 typ relay" "$WORK_DIR/turn-rt2.log"; then
      [ "$rc" = "0" ] || die "rt2: distinct relay ports observed but connection failed (rc=$rc, see $WORK_DIR/turn-rt2.log)"
      cp "$WORK_DIR/turnserver-a.log" "$WORK_DIR/turnserver-a-rt2.log"
      echo "[interop] relay-threads=2: distinct relay candidates 127.0.0.1:19586 and 127.0.0.1:19587 observed on attempt $attempt; both relay-only peers connected"
      return 0
    fi
    echo "[interop] rt2 attempt $attempt: both peers landed on the same relay thread/port (hash(client source port) % 2); retrying with a fresh server"
  done
  die "relay-threads=2: no attempt yielded distinct relay ports in 5 tries (hash-based thread assignment collided every time)"
}

# F2 follow-up (2, optional): relay-threads=1 single instance, only the
# offerer has TURN credentials; the answerer is host+srflx (no relay). Depends
# on the coturn container being able to reach the answerer's host/srflx
# candidates (works on this Docker Desktop host; may need firewall/LAN tweaks).
scenario_onesided() {
  local user pass
  user="$(sed -n 1p "$WORK_DIR/creds.txt")"
  pass="$(sed -n 2p "$WORK_DIR/creds.txt")"
  stop_turnservers
  start_single_instance 1 0
  start_capture turn-one-sided "udp port $CTRL_A or udp port $RELAY_A"
  sleep 1
  run_example turn-one-sided turn \
    --turn-a "turn:127.0.0.1:$CTRL_A?transport=udp" \
    --user "$user" --pass "$pass" \
    --b-mode stun --stun "127.0.0.1:$CTRL_A" --b-udp-bind 0.0.0.0:0 \
    --timeout 20 --sdp-out "$WORK_DIR/sdp-one-sided" \
    || die "single-sided TURN interop failed (see $WORK_DIR/turn-one-sided.log)"
  sleep 1
  stop_capture turn-one-sided
  summarize_pcap turn-one-sided
  cp "$WORK_DIR/turnserver-a.log" "$WORK_DIR/turnserver-a-one-sided.log"
}

# WP7q (task-27): standard TURN port pool — multiplex-peer is OFF (4.19.2 has no
# --no-multiplex-peer flag; it is simply not enabled). Each allocation gets its
# own relay socket/port from min-port..max-port, so two relay-only peers get
# distinct relayed addresses and no shared-peer demux conflict.
write_pool_config() {
  local secret="$1"
  cat > "$WORK_DIR/turnserver-pool.conf" <<EOF
# SgLink v7 interop: standard TURN port pool (generated by scripts/interop-stun-turn/run.sh)
# NOTE: coturn 4.19.2 has no --no-multiplex-peer flag; multiplex-peer is off by default.
#       (Do NOT add "multiplex-peer" here.)
listening-ip=0.0.0.0
listening-port=$CTRL_A
no-tcp
no-tls
fingerprint
relay-ip=$CIP
external-ip=127.0.0.1/$CIP
min-port=$POOL_MIN
max-port=$POOL_MAX
relay-threads=1
use-auth-secret
static-auth-secret=$secret
allow-loopback-peers
realm=sglink
cli=no
simple-log
log-file=/interop/turnserver-pool.log
verbose
EOF
}

start_pool_server() {
  local secret i ok=0
  secret="$(cat "$WORK_DIR/turn-secret.txt")"
  stop_turnservers
  write_pool_config "$secret"
  rm -f "$WORK_DIR/turnserver-pool.log"
  log "start single coturn A in STANDARD TURN PORT-POOL mode (min-port=$POOL_MIN max-port=$POOL_MAX, no multiplex-peer)"
  docker exec -d "$CONTAINER" /coturn-bin/turnserver -c /interop/turnserver-pool.conf
  for i in $(seq 1 40); do
    if docker exec "$CONTAINER" sh -c "ss -ulnp | grep -q ':$CTRL_A '"; then
      ok=1
      break
    fi
    sleep 0.5
  done
  [ "$ok" = "1" ] || { docker exec "$CONTAINER" sh -c 'tail -25 /interop/turnserver-pool.log 2>/dev/null' >&2 || true; die "pool turnserver did not listen in time"; }
  docker exec "$CONTAINER" sh -c "ss -ulnp | grep -E ':(19585|19586|19587|19595|19596) '" | tee "$WORK_DIR/ss-pool-startup.txt" || true
  grep -E "Total relay threads|UDP listener|multiplex" "$WORK_DIR/turnserver-pool.log" | tee "$WORK_DIR/turnserver-pool-startup.txt" || true
}

scenario_pool() {
  local user pass ports count
  user="$(sed -n 1p "$WORK_DIR/creds.txt")"
  pass="$(sed -n 2p "$WORK_DIR/creds.txt")"
  start_pool_server
  start_capture turn-pool "udp portrange $POOL_MIN-$POOL_MAX or udp port $CTRL_A"
  sleep 1
  run_example turn-pool turn \
    --turn-a "turn:127.0.0.1:$CTRL_A?transport=udp" \
    --turn-b "turn:127.0.0.1:$CTRL_A?transport=udp" \
    --user "$user" --pass "$pass" --timeout 25 --sdp-out "$WORK_DIR/sdp-pool" \
    || die "standard TURN port-pool interop failed (see $WORK_DIR/turn-pool.log)"
  sleep 1
  stop_capture turn-pool
  summarize_pcap turn-pool
  # Distinct relay ports from coturn's "Local relay addr: <ip>:<port>" lines.
  ports="$(grep -a "Local relay addr" "$WORK_DIR/turnserver-pool.log" | sed 's/.*://' | sort -u | tr '\n' ' ')"
  count="$(printf '%s\n' "$ports" | wc -w | tr -d ' ')"
  echo "[interop] standard TURN pool relay ports allocated: $ports (distinct=$count)"
  if [ "$count" -lt 2 ]; then
    die "standard TURN port pool did not allocate two distinct relay ports (got: $ports)"
  fi
  cp "$WORK_DIR/turnserver-pool.log" "$WORK_DIR/turnserver-a-pool.log"
}

# Optional (task-27): 3 relay-only clients against multiplex-peer relay-threads=2.
# Round-robin/thread assignment puts the 3rd client on the same relay thread as
# one of the first two -> same relay port -> pairing those two hits 400.
scenario_turn3() {
  local user pass attempt rc1 rc2
  user="$(sed -n 1p "$WORK_DIR/creds.txt")"
  pass="$(sed -n 2p "$WORK_DIR/creds.txt")"
  # 3 relay-only clients on relay-threads=2: with hash-based thread selection the 3rd
  # client shares a relay port with one of the first two in most runs (it may also be
  # the lone client on its thread -> retry). Both answer targets are tried per attempt.
  for attempt in 1 2 3 4; do
    stop_turnservers
    start_single_instance 2 1
    start_capture turn3 "udp port $CTRL_A or udp port $RELAY_A or udp port $RELAY_A2"
    sleep 1
    log "turn3 attempt $attempt/4 run 1/2: 3 relay-only clients; C answers A (--turn3-answer a)"
    if run_example turn3 turn3 --turn-a "turn:127.0.0.1:$CTRL_A?transport=udp" \
      --user "$user" --pass "$pass" --timeout 10 --turn3-answer a --sdp-out "$WORK_DIR/sdp-turn3"; then
      rc1=0
    else
      rc1=$?
    fi
    log "turn3 attempt $attempt/4 run 2/2: 3 relay-only clients; C answers B (--turn3-answer b)"
    if run_example turn3b turn3 --turn-a "turn:127.0.0.1:$CTRL_A?transport=udp" \
      --user "$user" --pass "$pass" --timeout 10 --turn3-answer b --sdp-out "$WORK_DIR/sdp-turn3b"; then
      rc2=0
    else
      rc2=$?
    fi
    sleep 1
    stop_capture turn3
    summarize_pcap turn3
    if grep -q "same_relay_port=true" "$WORK_DIR/turn3.log" "$WORK_DIR/turn3b.log" \
      && grep -aq "error 400: Peer address already used by another multiplex-peer allocation" "$WORK_DIR/turnserver-a.log"; then
      cp "$WORK_DIR/turnserver-a.log" "$WORK_DIR/turnserver-a-turn3.log"
      echo "[interop] turn3: 3rd relay-only client shares a relay port with one of the first two; same-port pair got coturn 400 as expected (attempt $attempt; rc1=$rc1 rc2=$rc2)"
      return 0
    fi
    echo "[interop] turn3 attempt $attempt: no same-relay-port pair observed (3rd client may have landed alone on the other thread); retrying with a fresh server"
  done
  die "turn3: no attempt produced a same-relay-port pair + coturn 400 in 4 tries"
}

# -------------------------------------------------------------------- main --
main() {
  case "$SCENARIO" in
    all|stun|turn|flow|rt2|onesided|pool|turn3) ;;
    *) die "unknown scenario '$SCENARIO' (expected all|stun|turn|flow|rt2|onesided|pool|turn3)" ;;
  esac
  preflight
  trap cleanup EXIT
  ensure_runtime_image
  start_container

  # Fresh REST secret each run; credentials expire after 900s.
  rm -f "$WORK_DIR/turn-secret.txt"
  ( umask 077; openssl rand -hex 32 > "$WORK_DIR/turn-secret.txt" )
  mint_credentials
  rm -f "$WORK_DIR/pcap-summary.txt"

  case "$SCENARIO" in
    stun)
      start_turnservers
      scenario_stun
      ;;
    turn)
      start_turnservers
      scenario_turn
      ;;
    flow)
      start_turnservers
      scenario_flow
      ;;
    rt2) scenario_rt2 ;;
    onesided) scenario_onesided ;;
    pool) scenario_pool ;;
    turn3) scenario_turn3 ;;
    all)
      start_turnservers
      scenario_stun
      scenario_turn
      scenario_flow
      scenario_rt2
      scenario_onesided
      scenario_pool
      scenario_turn3
      ;;
  esac

  log "evidence in $WORK_DIR"
  ls -l "$WORK_DIR"/*.log "$WORK_DIR"/*.pcap "$WORK_DIR"/sdp* 2>/dev/null || true
}

main "$@"
