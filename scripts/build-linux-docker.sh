#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# 在 Docker 中构建 SgLink Linux 客户端（复用 CrossDesk CI 镜像）
# 依赖：Docker；首次自动源码构建 xmake 3.1.3；容器内脚本见 scripts/linux/build-in-container.sh
# 用法：
#   bash scripts/build-linux-docker.sh                 # 桌面端
#   BUILD_TARGET=crossdesk-cli bash scripts/build-linux-docker.sh
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IMAGE="crossdesk/ubuntu20.04:buildenv-cuda12.6.3-gcc10-cmake3.31.6-pipewire0.3.48-xmake3.0.9-rust1.92.0"
XMAKE_TAG="v3.1.3"
XMAKE_SRC="${XMAKE_SRC:-/tmp/xmake-src}"
XMAKE_CACHE="${XMAKE_CACHE:-/tmp/xmake-cache}"
export CROSSDESK_VERSION="${CROSSDESK_VERSION:-0.1.0}"
export BUILD_TARGET="${BUILD_TARGET:-crossdesk}"
export USE_WAYLAND="${USE_WAYLAND:-false}"
mkdir -p "$XMAKE_CACHE"

if [ ! -x "${XMAKE_SRC}/build/xmake" ]; then
  echo ">> 构建 xmake ${XMAKE_TAG}（一次性）"
  rm -rf "${XMAKE_SRC}"; mkdir -p "${XMAKE_SRC}"
  curl -fsSL -o /tmp/xmake-src.tar.gz "https://github.com/xmake-io/xmake/releases/download/${XMAKE_TAG}/xmake-master.tar.gz"
  tar -xzf /tmp/xmake-src.tar.gz -C "${XMAKE_SRC}" --strip-components=1
  docker run --rm --entrypoint /bin/bash -v "${XMAKE_SRC}:/xmake-src" -w /xmake-src "$IMAGE" -c \
    'cd /xmake-src && ./configure >/tmp/conf.log 2>&1 && make -j"$(nproc)" >/tmp/make.log 2>&1'
fi

echo ">> 构建 SgLink Linux（target=${BUILD_TARGET} version=${CROSSDESK_VERSION} wayland=${USE_WAYLAND}）"
docker run --rm \
  -v "${ROOT}:/src" \
  -v "${XMAKE_SRC}:/xmake-src" \
  -v "${XMAKE_CACHE}:/data" \
  -w /src/client --entrypoint /bin/bash \
  -e CROSSDESK_VERSION -e BUILD_TARGET -e USE_WAYLAND \
  "$IMAGE" /src/scripts/linux/build-in-container.sh
echo ">> 产物目录：${ROOT}/client/build/linux/x86_64/release/"
