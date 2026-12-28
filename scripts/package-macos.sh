#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# 打包 macOS 安装包：SgLink.app（.app bundle）+ .dmg + .zip。
#
# 用法：
#   scripts/package-macos.sh                     # 构建 + 组装 + 签名 + dmg/zip
#   scripts/package-macos.sh --skip-build        # 复用 target/release/sglink-ui
#   scripts/package-macos.sh --version 0.1.0     # 覆盖版本号（默认读根 Cargo.toml）
#   scripts/package-macos.sh --arch x86_64       # 覆盖产物文件名里的架构名（默认按二进制探测）
#
# 产物（都在 dist/macos/ 下）：
#   SgLink.app/
#   SgLink-<version>-macos-<arch>.dmg
#   SgLink-<version>-macos-<arch>.zip
#   *.sha256
#
# 布局（程序按「exe 同级 logs/」写日志，见 docs/ai/计划-v8-安装包.md）：
#   SgLink.app/Contents/MacOS/sglink-ui        可执行文件
#   SgLink.app/Contents/MacOS/logs/            日志目录（0755；app 放在 /Applications 无写权限时
#                                              程序回退 ~/Library/Logs/SgLink）
#   SgLink.app/Contents/Resources/SgLink.icns  图标
#   SgLink.app/Contents/Info.plist             bundle 元数据
#
# 签名：ad-hoc（codesign --force --deep --sign -）。没有 Apple Developer ID，
# 首次打开会提示「未验证的开发者」→ 右键「打开」；详见安装包文档「未验证项」。
#
# 注意：macOS 自带 bash 3.2；变量后紧跟中文时一律写 ${var}。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

SKIP_BUILD=0
VERSION=""
ARCH=""

while [ $# -gt 0 ]; do
  case "$1" in
    --skip-build) SKIP_BUILD=1; shift ;;
    --version) VERSION="${2:?--version 需要参数}"; shift 2 ;;
    --arch) ARCH="${2:?--arch 需要参数}"; shift 2 ;;
    --help|-h)
      awk 'NR > 1 { if ($0 ~ /^#/) { sub(/^# ?/, ""); print } else { exit } }' "$0"
      exit 0
      ;;
    *) printf '未知参数: %s（--help 查看用法）\n' "$1" >&2; exit 2 ;;
  esac
done

log() { printf '>> %s\n' "$*"; }

# workspace 版本号（根 Cargo.toml 的 [workspace.package] version）
read_version() {
  awk '
    /^\[workspace\.package\]/ { in_pkg = 1; next }
    /^\[/ { in_pkg = 0 }
    in_pkg && /^version[[:space:]]*=/ {
      line = $0
      gsub(/["[:space:],]/, "", line)
      sub(/^version=/, "", line)
      print line
      exit
    }
  ' Cargo.toml
}

if [ -z "${VERSION}" ]; then
  VERSION="$(read_version)"
fi
if [ -z "${VERSION}" ]; then
  printf '无法从 Cargo.toml 读取版本号（可用 --version 覆盖）\n' >&2
  exit 1
fi
VERSION="${VERSION#v}"

BIN="target/release/sglink-ui"
APP="dist/macos/SgLink.app"
CONTENTS="${APP}/Contents"
MACOS_DIR="${CONTENTS}/MacOS"
RES_DIR="${CONTENTS}/Resources"

if [ "${SKIP_BUILD}" = 1 ]; then
  log "跳过构建（--skip-build）"
else
  log "构建 sglink-ui（release，可能要 5–10 分钟）"
  cargo build --release -p sglink-ui
fi

if [ ! -f "${BIN}" ]; then
  printf '缺少 %s（先 cargo build --release -p sglink-ui）\n' "${BIN}" >&2
  exit 1
fi

if [ -z "${ARCH}" ]; then
  if command -v lipo >/dev/null 2>&1; then
    ARCH="$(lipo -archs "${BIN}" 2>/dev/null | awk '{print $1}' | sed 's/^x86_64h$/x86_64/')"
  fi
  if [ -z "${ARCH}" ]; then
    ARCH="$(uname -m)"
  fi
fi

log "版本 ${VERSION} / 架构 ${ARCH}"

log "组装 ${APP}"
rm -rf "${APP}"
mkdir -p "${MACOS_DIR}" "${RES_DIR}"

cp "${BIN}" "${MACOS_DIR}/sglink-ui"
chmod 0755 "${MACOS_DIR}/sglink-ui"

# 日志目录：与可执行文件同级（程序写日志的第一选择；不可写时程序自行回退
# ~/Library/Logs/SgLink）。目录必须在签名前创建，避免安装后改 bundle 内容。
mkdir -p "${MACOS_DIR}/logs"
chmod 0755 "${MACOS_DIR}/logs"
cat > "${MACOS_DIR}/logs/README.txt" <<'TXT'
SgLink 日志目录
==============

SgLink 把运行日志写在本目录（与 sglink-ui 可执行文件同级），
文件名形如 sglink-ui-YYYYMMDD.log（按天追加）。

如果本目录不可写（例如 app 被放到其它用户的 /Applications），
程序依次回退到 Contents/Resources/logs 和 ~/Library/Logs/SgLink；
也可以用环境变量 SGLINK_LOG_DIR 显式指定。

反馈问题时，请把整个 logs 目录打包（或其中最新的 sglink-ui-*.log）附上。
TXT

# 清掉本机试跑留下的日志（否则会被打进安装包，且让 bundle 的签名封条失效）。
rm -f "${MACOS_DIR}/logs"/*.log 2>/dev/null || true

cat > "${CONTENTS}/PkgInfo" <<'TXT'
APPL????
TXT

# 图标：优先用仓库里现成的 .icns；没有就用 sg.iconset 现场生成；都没有就跳过（app 仍可启动）。
ICON_SRC="assets/brand/sg.icns"
ICON_SET="assets/brand/sg.iconset"
if [ -f "${ICON_SRC}" ]; then
  cp "${ICON_SRC}" "${RES_DIR}/SgLink.icns"
  log "图标：assets/brand/sg.icns"
elif [ -d "${ICON_SET}" ]; then
  iconutil -c icns "${ICON_SET}" -o "${RES_DIR}/SgLink.icns"
  log "图标：由 assets/brand/sg.iconset 生成"
else
  log "图标：未找到 sg.icns / sg.iconset，跳过（使用系统默认图标）"
fi

cat > "${CONTENTS}/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key>
    <string>com.sglink.ui</string>
    <key>CFBundleName</key>
    <string>SgLink</string>
    <key>CFBundleDisplayName</key>
    <string>SgLink</string>
    <key>CFBundleExecutable</key>
    <string>sglink-ui</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleSignature</key>
    <string>????</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleIconFile</key>
    <string>SgLink</string>
    <key>LSMinimumSystemVersion</key>
    <string>11.0</string>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.utilities</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSPrincipalClass</key>
    <string>NSApplication</string>
    <key>NSHumanReadableCopyright</key>
    <string>Copyright © 2026 The SgLink contributors. AGPL-3.0-or-later.</string>
</dict>
</plist>
PLIST

# 许可证随包分发（AGPL 要求）。
for f in LICENSE CHANGELOG.md; do
  [ -f "${f}" ] && cp "${f}" "${RES_DIR}/"
done

log "校验 Info.plist"
plutil -lint "${CONTENTS}/Info.plist"

log "ad-hoc 签名（codesign --force --deep --sign -）"
# ad-hoc 签名：没有 Developer ID 证书，仍能避免「未签名」被直接拒绝；首次打开会提示
# 「未验证的开发者」，需要右键「打开」（见安装包文档）。
codesign --force --deep --sign - "${APP}"
codesign --verify --deep --strict "${APP}" || log "警告：codesign --verify 未通过（ad-hoc 签名常见，不影响本机测试）"
codesign -dv "${APP}" 2>&1 | sed -n '1,6p'

mkdir -p dist/macos
DMG="dist/macos/SgLink-${VERSION}-macos-${ARCH}.dmg"
ZIP="dist/macos/SgLink-${VERSION}-macos-${ARCH}.zip"

log "生成 ${DMG}（hdiutil，含 Applications 快捷方式）"
STAGE="dist/macos/dmg-root"
rm -rf "${STAGE}"
mkdir -p "${STAGE}"
cp -R "${APP}" "${STAGE}/SgLink.app"
ln -s /Applications "${STAGE}/Applications"
rm -f "${DMG}"
hdiutil create \
  -volname "SgLink ${VERSION}" \
  -srcfolder "${STAGE}" \
  -fs HFS+ \
  -format UDZO \
  -ov \
  "${DMG}" >/dev/null
rm -rf "${STAGE}"

log "生成 ${ZIP}（ditto -c -k --sequesterRsrc）"
rm -f "${ZIP}"
ditto -c -k --sequesterRsrc --keepParent "${APP}" "${ZIP}"

if command -v shasum >/dev/null 2>&1; then
  ( cd dist/macos && shasum -a 256 "$(basename "${DMG}")" "$(basename "${ZIP}")" > SHA256SUMS.txt )
  log "SHA256SUMS.txt 已写入 dist/macos/"
fi

log "产物"
ls -lh "${DMG}" "${ZIP}" | awk '{print "   " $9 "  " $5}'
printf '   %s（bundle）\n' "${APP}"
log "完成"
