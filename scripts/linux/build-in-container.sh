#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# 在 CrossDesk CI 镜像内执行：安装系统依赖 + meson shim + 配置并编译 SgLink Linux 客户端
set -euo pipefail
VERSION="${CROSSDESK_VERSION:-0.1.0}"
BUILD_TARGET="${BUILD_TARGET:-crossdesk}"      # crossdesk | crossdesk-cli
USE_WAYLAND="${USE_WAYLAND:-false}"
export XMAKE_PROGRAM_DIR=/xmake-src/xmake
export PATH=/xmake-src/build:/opt/cargo/bin:/root/.local/bin:$PATH

echo ">> system deps"
apt-get update -qq >/tmp/apt-update.log 2>&1 || true
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq \
  libfuse3-dev libfuse-dev libxkbcommon-dev libxkbcommon-x11-dev libxtst-dev libxrandr-dev \
  libxi-dev libxcursor-dev libxinerama-dev libegl1-mesa-dev libgl1-mesa-dev \
  libfontconfig1-dev libfreetype6-dev libdbus-1-dev libfribidi-dev \
  >>/tmp/apt-install.log 2>&1 || true
# 可选包（部分 focal 仓库不存在，缺失不阻塞）
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq \
  libharfbuzz-dev libappindicator3-dev libayatana-appindicator3-dev \
  >>/tmp/apt-install.log 2>&1 || true
# pipewire 开发包在 focal 仓库不存在（镜像内为自编译），Wayland 构建时才需要；缺失不阻塞
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq libpipewire-0.3-dev \
  >>/tmp/apt-install.log 2>&1 || true
if [ ! -f /usr/include/fuse3/fuse.h ]; then
  echo ">> ERROR: libfuse3-dev 安装失败，见 /tmp/apt-install.log"; tail -5 /tmp/apt-install.log || true; exit 2
fi
echo ">> system deps ok"

# 系统 meson（xmake 官方 meson 包在容器 Python 3.12 下崩溃）
pip3 install --quiet 'meson>=1.5' >/dev/null 2>&1 || true
MESON_RECIPE=/data/.xmake/repositories/xmake-repo/packages/m/meson/xmake.lua
patch_meson() {
  [ -f "$MESON_RECIPE" ] || return 0
  cat > "$MESON_RECIPE" <<'LUA'
package("meson")
    set_kind("binary")
    set_homepage("https://mesonbuild.com/")
    set_description("Fast and user friendly build system (SgLink: system meson).")
    set_license("Apache-2.0")
    add_versions("1.12.1", "ab0a6ca09f8ef70c564c8241fb5a23957886a0b53fb58412b5e07eaf07dba743")
    on_install(function (package)
        os.mkdir(package:installdir("bin"))
        local f = io.open(package:installdir("bin/meson"), "w")
        f:write("#!/bin/sh\nexec /usr/local/bin/meson \"$@\"\n")
        f:close()
        os.chmod(package:installdir("bin/meson"), "0755")
    end)
package_end()
LUA
  echo ">> meson recipe overridden (system meson)"
}

CONFIG_ARGS=(-c -m release --CROSSDESK_VERSION="$VERSION" --USE_CUDA=false --USE_WAYLAND="$USE_WAYLAND" --USE_DRM=false -y)
echo ">> configure (target=$BUILD_TARGET, wayland=$USE_WAYLAND)"
if ! xmake f "${CONFIG_ARGS[@]}"; then
  patch_meson
  xmake f "${CONFIG_ARGS[@]}"
fi
echo ">> build $BUILD_TARGET"
xmake b -vy "$BUILD_TARGET"
echo ">> build ok: $(ls -1 build/linux/x86_64/release/ | tr '\n' ' ')"
