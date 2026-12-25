#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# 打包 Linux 发行产物（客户端/服务端/控制面/CLI/FFI 库 + 文档）为 tar.gz。
# 用法：./scripts/package-release.sh [版本号]  (默认 v0.1.0-m1)
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="${1:-v0.1.0-m1}"
OUT="${ROOT}/dist"
STAGE="${OUT}/sglink-${VERSION}-linux-x86_64"
rm -rf "$STAGE"; mkdir -p "$STAGE"/{bin,lib,share/docs,share/icons}

cp "$ROOT/client/build/linux/x86_64/release/crossdesk" "$STAGE/bin/sglink"
[ -f "$ROOT/client/build/linux/x86_64/release/crossdesk-cli" ] && cp "$ROOT/client/build/linux/x86_64/release/crossdesk-cli" "$STAGE/bin/sglink-cli"
cp "$ROOT/services/server/build/linux/x86_64/release/crossdesk_server" "$STAGE/bin/sglink-server"
cp "$ROOT/target/debug/sglink-control" "$STAGE/bin/sglink-control"
cp "$ROOT/target/debug/sglink" "$STAGE/bin/sglink-ticket" 2>/dev/null || true
cp "$ROOT/target/release/libsglink_ffi.so" "$STAGE/lib/"
cp -r "$ROOT/docs/." "$STAGE/share/docs/"
cp "$ROOT/CHANGELOG.md" "$ROOT/LICENSE" "$ROOT/README.md" "$STAGE/"
cp "$ROOT"/assets/brand/sg-icon-256.png "$STAGE/share/icons/sglink-256.png" 2>/dev/null || true
cat > "$STAGE/README-RELEASE.md" <<'TXT'
SgLink 发行包（Linux x86_64，M1 预览）

bin/sglink            桌面客户端（含 Rust 核心动态库依赖 lib/libsglink_ffi.so）
bin/sglink-cli        CLI 控制器/桥接工具
bin/sglink-server     信令/中继服务端
bin/sglink-control    Rust 控制面（设备/票据/审计，含内置管理台 http://host:9191/）
bin/sglink-ticket     票据签发/验签 CLI
lib/libsglink_ffi.so  Rust 核心 C ABI

运行：
  LD_LIBRARY_PATH=lib ./bin/sglink
  SGLINK_CONTROL_ADDR=0.0.0.0:9191 ./bin/sglink-control
TXT
tar -C "$OUT" -czf "${OUT}/sglink-${VERSION}-linux-x86_64.tar.gz" "sglink-${VERSION}-linux-x86_64"
echo "package: ${OUT}/sglink-${VERSION}-linux-x86_64.tar.gz"
if command -v sha256sum >/dev/null 2>&1; then
  sha256sum "${OUT}/sglink-${VERSION}-linux-x86_64.tar.gz" | tee "${OUT}/sglink-${VERSION}-linux-x86_64.tar.gz.sha256"
else
  shasum -a 256 "${OUT}/sglink-${VERSION}-linux-x86_64.tar.gz" | tee "${OUT}/sglink-${VERSION}-linux-x86_64.tar.gz.sha256"
fi
