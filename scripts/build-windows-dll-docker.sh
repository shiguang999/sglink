#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# 在 Docker 中交叉编译 Windows 版 Rust 核心（sglink_ffi.dll）。
# 说明：C++ 桌面客户端仍需在 Windows 上构建（见 docs/Windows构建指南.md）。
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IMAGE="${SGLINK_WIN_DLL_IMAGE:-sglink-win-dll:latest}"

echo ">> 构建镜像（首次较慢）"
docker build -q -t "$IMAGE" -f "$ROOT/docker/windows-dll/Dockerfile" "$ROOT/docker/windows-dll"

echo ">> 交叉编译 sglink_ffi.dll"
docker run --rm -v "$ROOT:/src" -v /tmp/sglink-cargo-win:/usr/local/cargo/registry \
  -w /src "$IMAGE"

mkdir -p "$ROOT/dist/windows"
cp "$ROOT/target/x86_64-pc-windows-gnu/release/sglink_ffi.dll" "$ROOT/dist/windows/" 2>/dev/null || \
  cp "$ROOT/target/x86_64-pc-windows-gnu/release/sglink_ffi.dll" "$ROOT/dist/windows/"
file "$ROOT/dist/windows/sglink_ffi.dll"
echo ">> 产物：$ROOT/dist/windows/sglink_ffi.dll"
