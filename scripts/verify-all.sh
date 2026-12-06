#!/usr/bin/env bash
# SgLink M1 全量验证：fmt + clippy(-D warnings) + 测试 + 控制面冒烟 + NAPI 构建。
# 用法：./scripts/verify-all.sh
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
export PATH="$HOME/.cargo/bin:$PATH"
# 本机 ~/.cargo 配置的镜像不可达时，用独立 CARGO_HOME（CI 上可去掉）
if [ -z "${CARGO_HOME:-}" ] && [ -d /tmp/cargo-home ]; then
  export CARGO_HOME=/tmp/cargo-home
fi

echo ">> cargo fmt --check"
cargo fmt --all -- --check

echo ">> cargo clippy -D warnings"
cargo clippy --workspace --all-targets -- -D warnings

echo ">> cargo test --workspace"
cargo test --workspace

echo ">> control plane smoke"
cargo build -p sglink-control >/dev/null
DATA="$(mktemp -u /tmp/sglink-control-verify-XXXXXX.json)"
PORT=19191
SGLINK_CONTROL_ADDR="127.0.0.1:${PORT}" SGLINK_CONTROL_DATA="$DATA" ./target/debug/sglink-control >/tmp/sglink-control-verify.log 2>&1 &
PID=$!
cleanup() { kill "$PID" 2>/dev/null || true; wait "$PID" 2>/dev/null || true; rm -f "$DATA" "$DATA.tmp"; }
trap cleanup EXIT
for _ in $(seq 1 30); do
  if curl -fsS "http://127.0.0.1:${PORT}/health" >/dev/null 2>&1; then break; fi
  sleep 0.2
done
curl -fsS "http://127.0.0.1:${PORT}/health"
echo
curl -fsS -X POST -H 'Content-Type: application/json' \
  -d '{"kind":"verify","subject":"ci","detail":"smoke"}' \
  "http://127.0.0.1:${PORT}/v1/audit" >/dev/null
curl -fsS "http://127.0.0.1:${PORT}/v1/audit?limit=1" | grep -q '"kind":"verify"'
echo "control plane smoke: ok"

echo ">> NAPI build"
cargo build -p sglink-napi >/dev/null
if command -v node >/dev/null 2>&1; then
  TMP_NODE="$(mktemp -d)"
  cp target/debug/libsglink_napi.dylib "$TMP_NODE/sglink_napi.node" 2>/dev/null || \
    cp target/debug/libsglink_napi.so "$TMP_NODE/sglink_napi.node"
  node "$ROOT/bindings/harmony/test-napi.js" "$TMP_NODE/sglink_napi.node"
  rm -rf "$TMP_NODE"
else
  echo "node not found, skip NAPI smoke"
fi

echo "ALL CHECKS PASSED"
