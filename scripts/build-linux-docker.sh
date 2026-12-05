#!/usr/bin/env bash
# 在 Docker 中构建 SgLink Linux 客户端（复用 CrossDesk CI 镜像 + 源码构建 xmake 3.1.3）
# 背景：镜像自带 xmake 3.0.9 < 工程要求 3.1.1；且 xmake 官方 meson 包在容器内安装会崩溃，
#       故用系统 meson（pip 安装）+ 本地覆盖 recipe 绕过。
# 用法：bash scripts/build-linux-docker.sh
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IMAGE="crossdesk/ubuntu20.04:buildenv-cuda12.6.3-gcc10-cmake3.31.6-pipewire0.3.48-xmake3.0.9-rust1.92.0"
XMAKE_TAG="v3.1.3"
XMAKE_SRC="${XMAKE_SRC:-/tmp/xmake-src}"
XMAKE_CACHE="${XMAKE_CACHE:-/tmp/xmake-cache}"
VERSION="${CROSSDESK_VERSION:-0.1.0}"
mkdir -p "$XMAKE_CACHE"

if [ ! -x "${XMAKE_SRC}/build/xmake" ] || [ ! -d "${XMAKE_SRC}/xmake/core" ]; then
  echo ">> 构建 xmake ${XMAKE_TAG}（一次性）"
  rm -rf "${XMAKE_SRC}"; mkdir -p "${XMAKE_SRC}"
  curl -fsSL -o /tmp/xmake-src.tar.gz "https://github.com/xmake-io/xmake/releases/download/${XMAKE_TAG}/xmake-master.tar.gz"
  tar -xzf /tmp/xmake-src.tar.gz -C "${XMAKE_SRC}" --strip-components=1
  docker run --rm --entrypoint /bin/bash -v "${XMAKE_SRC}:/xmake-src" -w /xmake-src "$IMAGE" -c \
    'cd /xmake-src && ./configure >/tmp/conf.log 2>&1 && make -j"$(nproc)" >/tmp/make.log 2>&1'
fi

echo ">> 构建 SgLink Linux 客户端（Docker，版本 ${VERSION}）"
docker run --rm \
  -v "${ROOT}/client:/src" \
  -v "${XMAKE_SRC}:/xmake-src" \
  -v "${XMAKE_CACHE}:/data" \
  -w /src --entrypoint /bin/bash "$IMAGE" -c "
set -e
export XMAKE_PROGRAM_DIR=/xmake-src/xmake
export PATH=/xmake-src/build:/opt/cargo/bin:/root/.local/bin:\$PATH
# 1) 系统 meson（xmake 官方 meson 包在容器内 Python 3.12 下崩溃）
pip3 install --quiet 'meson>=1.5' >/dev/null 2>&1 || true
MESON_RECIPE=/data/.xmake/repositories/xmake-repo/packages/m/meson/xmake.lua
patch_meson() {
  if [ -f \"\$MESON_RECIPE\" ]; then
    cat > \"\$MESON_RECIPE\" <<'LUA'
package(\"meson\")
    set_kind(\"binary\")
    set_homepage(\"https://mesonbuild.com/\")
    set_description(\"Fast and user friendly build system (SgLink: system meson).\")
    set_license(\"Apache-2.0\")
    add_versions(\"1.12.1\", \"ab0a6ca09f8ef70c564c8241fb5a23957886a0b53fb58412b5e07eaf07dba743\")
    on_install(function (package)
        os.mkdir(package:installdir(\"bin\"))
        local f = io.open(package:installdir(\"bin/meson\"), \"w\")
        f:write(\"#!/bin/sh\\nexec /usr/local/bin/meson \\\"\\\$@\\\"\\n\")
        f:close()
        os.chmod(package:installdir(\"bin/meson\"), \"0755\")
    end)
package_end()
LUA
    echo \">> 已覆盖 meson recipe 使用系统 meson\"
  fi
}
# 2) 首次配置（触发仓库下载；meson 失败则打补丁重试）
if ! xmake f -c -m release --CROSSDESK_VERSION=${VERSION} --USE_CUDA=false --USE_WAYLAND=false --USE_DRM=false -y; then
  patch_meson
  xmake f -c -m release --CROSSDESK_VERSION=${VERSION} --USE_CUDA=false --USE_WAYLAND=false --USE_DRM=false -y
fi
# 3) 编译
xmake b -vy crossdesk
"
echo ">> 产物：${ROOT}/client/build/linux/x86_64/release/"
