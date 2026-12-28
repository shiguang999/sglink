#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# SgLink 当前全量门禁（2026-12-25 起；2026-12-27 WP19h 删除 M1 legacy 冒烟与 CrossDesk 旧脚本）。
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
#   ./scripts/verify-all.sh --help
#
# 说明：
#   - 旧 M1 的 control plane HTTP 冒烟与 NAPI/Node 冒烟（依赖 bindings/harmony/test-napi.js）
#     已随 legacy 目录于 2026-12-27（WP19h）删除，不再提供开关。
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
for arg in "$@"; do
  case "$arg" in
    --strict) STRICT=1 ;;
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
  echo "   （规范 WARN 清零后可改用 --strict 并接入 CI；债务见 docs/ai/调研-目录清理清单.md）"
fi

echo "ALL CHECKS PASSED"
