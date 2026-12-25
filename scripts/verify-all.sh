#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# SgLink 当前全量门禁（2026-12-25 起；之前是 M1 时代的 fmt+clippy+test+control+NAPI）。
#
# 默认依次执行：
#   1. cargo fmt --all -- --check
#   2. cargo clippy --workspace --all-targets -- -D warnings
#   3. cargo test --workspace
#   4. ./scripts/check-conventions.sh（目录/命名/SPDX 规范；默认非 strict，WARN 只提示）
#
# 用法：
#   ./scripts/verify-all.sh                      # 当前门禁（默认）
#   ./scripts/verify-all.sh --strict             # 规范检查 --strict（WARN 也失败；WARN 清零后接入 CI）
#   ./scripts/verify-all.sh --with-legacy-smoke  # 追加旧 M1 冒烟：控制面 HTTP + NAPI/Node
#   ./scripts/verify-all.sh --help
#
# 说明：
#   - 旧 M1 的 control plane HTTP 冒烟、NAPI 构建 + Node 冒烟仍可用，但 M1（control/napi）已不是
#     当前 v7 远程主链路，默认不跑；需要时加 --with-legacy-smoke。NAPI 冒烟会读
#     bindings/harmony/test-napi.js，找不到 node / 脚本 / 动态库时明确跳过（不报错）。
#   - `cargo clippy ... -D warnings` 只约束 Rust lint；sglink-ui 的 build script 打印的 slint
#     编译输出不是 clippy lint（此前实际运行通过）。
#   - 本脚本只在本仓库内构建/测试，不改系统配置；不 commit / 不 push。
#
# 退出码：0 全部通过；其它为对应步骤失败（--strict 下 check-conventions 有 WARN 也失败）。
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
export PATH="$HOME/.cargo/bin:$PATH"
# 本机 ~/.cargo 配置的镜像不可达时，用独立 CARGO_HOME（CI 上可去掉）
if [ -z "${CARGO_HOME:-}" ] && [ -d /tmp/cargo-home ]; then
  export CARGO_HOME=/tmp/cargo-home
fi

STRICT=0
LEGACY_SMOKE=0
for arg in "$@"; do
  case "$arg" in
    --strict) STRICT=1 ;;
    --with-legacy-smoke) LEGACY_SMOKE=1 ;;
    --help|-h)
      awk 'NR > 1 { if ($0 ~ /^#/) { sub(/^# ?/, ""); print } else { exit } }' "$0"
      exit 0
      ;;
    *)
      printf '未知参数: %s（用 --help 查看用法）\n' "$arg" >&2
      exit 2
      ;;
  esac
done

echo ">> [1/4] cargo fmt --all -- --check"
cargo fmt --all -- --check

echo ">> [2/4] cargo clippy --workspace --all-targets -- -D warnings"
cargo clippy --workspace --all-targets -- -D warnings

echo ">> [3/4] cargo test --workspace"
cargo test --workspace

if [ "$STRICT" = 1 ]; then
  echo ">> [4/4] ./scripts/check-conventions.sh --strict（WARN 视为失败）"
  ./scripts/check-conventions.sh --strict
else
  echo ">> [4/4] ./scripts/check-conventions.sh（非 strict：WARN 只提示，不阻断）"
  ./scripts/check-conventions.sh
  echo "   （规范 WARN 清零后可改用 --strict 并接入 CI；债务见 docs/调研-目录清理清单.md）"
fi

# 旧 control 冒烟的子进程/临时目录：用全局变量，保证 EXIT trap 在函数返回后仍能清理。
CONTROL_PID=""
CONTROL_DATA_DIR=""
cleanup_control() {
  if [ -n "${CONTROL_PID:-}" ]; then
    kill "$CONTROL_PID" 2>/dev/null || true
    wait "$CONTROL_PID" 2>/dev/null || true
  fi
  if [ -n "${CONTROL_DATA_DIR:-}" ]; then
    rm -rf "$CONTROL_DATA_DIR"
  fi
  CONTROL_PID=""
  CONTROL_DATA_DIR=""
}

run_legacy_smoke() {
  echo ">> [legacy] control plane smoke（M1，非当前主链路）"
  cargo build -p sglink-control >/dev/null
  local data port
  CONTROL_DATA_DIR="$(mktemp -d "${TMPDIR:-/tmp}/sglink-control-verify.XXXXXX")"
  data="$CONTROL_DATA_DIR/control.json"
  port="${SGLINK_VERIFY_CONTROL_PORT:-19191}"
  SGLINK_CONTROL_ADDR="127.0.0.1:${port}" SGLINK_CONTROL_DATA="$data" \
    ./target/debug/sglink-control >"$CONTROL_DATA_DIR/control.log" 2>&1 &
  CONTROL_PID=$!
  trap cleanup_control EXIT
  for _ in $(seq 1 30); do
    if curl -fsS "http://127.0.0.1:${port}/health" >/dev/null 2>&1; then break; fi
    sleep 0.2
  done
  curl -fsS "http://127.0.0.1:${port}/health"
  echo
  curl -fsS -X POST -H 'Content-Type: application/json' \
    -d '{"kind":"verify","subject":"ci","detail":"smoke"}' \
    "http://127.0.0.1:${port}/v1/audit" >/dev/null
  curl -fsS "http://127.0.0.1:${port}/v1/audit?limit=1" | grep -q '"kind":"verify"'
  echo "control plane smoke: ok"
  cleanup_control
  trap - EXIT

  echo ">> [legacy] NAPI build + Node smoke（M1，非当前主链路）"
  cargo build -p sglink-napi >/dev/null
  if ! command -v node >/dev/null 2>&1; then
    echo "node not found, skip NAPI smoke"
    return 0
  fi
  if [ ! -f "$ROOT/bindings/harmony/test-napi.js" ]; then
    echo "bindings/harmony/test-napi.js not found, skip NAPI smoke"
    return 0
  fi
  local lib tmp_node
  lib="$ROOT/target/debug/libsglink_napi.dylib"
  [ -f "$lib" ] || lib="$ROOT/target/debug/libsglink_napi.so"
  if [ ! -f "$lib" ]; then
    echo "libsglink_napi.{dylib,so} not found, skip NAPI smoke"
    return 0
  fi
  tmp_node="$(mktemp -d "${TMPDIR:-/tmp}/sglink-napi-verify.XXXXXX")"
  cp "$lib" "$tmp_node/sglink_napi.node"
  node "$ROOT/bindings/harmony/test-napi.js" "$tmp_node/sglink_napi.node"
  rm -rf "$tmp_node"
}

if [ "$LEGACY_SMOKE" = 1 ]; then
  run_legacy_smoke
fi

echo "ALL CHECKS PASSED"
