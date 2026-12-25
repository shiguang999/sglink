#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# 构建 Rust 核心 + Linux 客户端，并部署到已运行的 sglink-host 容器验证。
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IMAGE="crossdesk/ubuntu20.04:buildenv-cuda12.6.3-gcc10-cmake3.31.6-pipewire0.3.48-xmake3.0.9-rust1.92.0"
HOST_CONTAINER="${HOST_CONTAINER:-sglink-host}"

echo ">> 1/4 构建 Rust 核心（libsglink_ffi.so）"
docker run --rm -v "${ROOT}:/src" -v /tmp/xmake-cache:/data -w /src -e CARGO_HOME=/data/cargo-home \
  --entrypoint /bin/bash "$IMAGE" -c 'export PATH=/opt/cargo/bin:$PATH; cargo build --release -p sglink-ffi' >/tmp/rust-ffi.log 2>&1 \
  || { echo "Rust 构建失败，见 /tmp/rust-ffi.log"; exit 1; }
echo "   ok: $(ls -lh "${ROOT}/target/release/libsglink_ffi.so" | awk '{print $5}')"

echo ">> 2/4 构建 Linux 客户端（Docker/xmake）"
bash "${ROOT}/scripts/build-linux-docker.sh" >/tmp/client-build.log 2>&1 \
  || { echo "客户端构建失败，见 /tmp/client-build.log"; exit 1; }
echo "   ok: ${ROOT}/client/build/linux/x86_64/release/crossdesk"

echo ">> 3/4 部署到 ${HOST_CONTAINER}"
docker cp "${ROOT}/client/build/linux/x86_64/release/crossdesk" "${HOST_CONTAINER}:/opt/crossdesk"
docker cp "${ROOT}/target/release/libsglink_ffi.so" "${HOST_CONTAINER}:/opt/libsglink_ffi.so"
docker cp "${ROOT}/scripts/e2e/host-run.sh" "${HOST_CONTAINER}:/tmp/run-host.sh"
docker exec "${HOST_CONTAINER}" bash -c 'chmod +x /opt/crossdesk /tmp/run-host.sh'
docker exec -d "${HOST_CONTAINER}" bash /tmp/run-host.sh
sleep 18

echo ">> 4/4 验证"
docker exec "${HOST_CONTAINER}" bash -c 'grep -aE "SgLink (FFI bridge|identity|interconnect)" /root/.cache/SgLink/logs/crossdesk.log | tail -3'
echo "   控制台命令：docker exec ${HOST_CONTAINER} sh -c 'echo status > /tmp/host-in2'"
