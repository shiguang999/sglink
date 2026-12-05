#!/usr/bin/env bash
# 在 Linux/macOS 上交叉编译 Windows 版本的 LAN 远程协助工具。
#
# v2.0（Wails v3 新界面，feat/wails-ui）需要 Go 1.26+；程序需要 Windows 10+
# 和 WebView2（Win10/11 一般自带）。旧界面分支仍用 Go 1.20 支持 Win7。用法：
#   ./build.sh [版本号] [输出目录]
#
# 如果系统里装了 mingw-w64 交叉编译器，会自动启用 cgo 并编入 DXGI 桌面复制
# 采集（Windows 8+ 生效，Windows 7 自动退回 GDI）；没有编译器则编译纯 GDI
# 版本，功能完全可用，只是少了 DXGI 加速。
set -euo pipefail
cd "$(dirname "$0")"

VERSION="${1:-2.1.0}"
OUT="${2:-dist}"

if ! command -v go >/dev/null 2>&1; then
  echo "错误：找不到 go 命令，请先安装 Go 1.20.x" >&2
  exit 1
fi

GO_VERSION="$(go env GOVERSION)"
case "$GO_VERSION" in
  go1.2[6-9]*|go1.[3-9]*) ;;
  *) echo "错误：新界面（Wails v3）需要 Go 1.26 及以上，当前 $GO_VERSION" >&2; exit 1 ;;
esac

CC_X64="${CC_X64:-x86_64-w64-mingw32-gcc}"
CC_X86="${CC_X86:-i686-w64-mingw32-gcc}"

USE_CGO=0
if command -v "$CC_X64" >/dev/null 2>&1 && command -v "$CC_X86" >/dev/null 2>&1; then
  USE_CGO=1
  echo "==> 检测到 mingw-w64：启用 cgo，DXGI 桌面复制采集（Windows 8+）与 H.264/H.265 视频编码可用"
else
  echo "==> 未检测到 mingw-w64：编译纯 GDI 版本（无 DXGI 加速，功能不受影响）"
  echo "    需要 DXGI 时先安装：apt-get install gcc-mingw-w64-x86-64 gcc-mingw-w64-i686"
fi

# FFmpeg (x264 + NVENC / AMF / Quick Sync), built by scripts/build-ffmpeg.sh
# into $FFMPEG_ROOT/out-x86_64 and out-i686. Without it the program uses
# Media Foundation only.
FFMPEG_ROOT="${FFMPEG_ROOT:-$HOME/ffbuild}"
USE_FFMPEG=0
if [[ "$USE_CGO" == 1 && -f "$FFMPEG_ROOT/out-x86_64/ldflags.txt" && -f "$FFMPEG_ROOT/out-i686/ldflags.txt" ]]; then
  USE_FFMPEG=1
  echo "==> 检测到 FFmpeg（$FFMPEG_ROOT）：启用 FFmpeg 编解码（x264 / NVENC / AMF / QSV）"
fi

export GOOS=windows
LDFLAGS="-s -w -H windowsgui -X main.version=${VERSION}"

mkdir -p "$OUT"
rm -f "$OUT"/mxpy_rd_*.exe "$OUT"/mxpyrd-relay-*  # 旧产物（v1.25 起不再生成 mxpyrd-relay、经典界面版）

# 版本信息（属性 → 详细信息）：有 mingw 的 windres 时，每个 exe 编译前按版本号
# 重新生成 rsrc_windows_*.syso（清单 + 图标 + VERSIONINFO），结束后还原仓库里的文件。
WINDRES_X64="${WINDRES_X64:-x86_64-w64-mingw32-windres}"
WINDRES_X86="${WINDRES_X86:-i686-w64-mingw32-windres}"
USE_VERRES=0
if command -v "$WINDRES_X64" >/dev/null 2>&1 && command -v "$WINDRES_X86" >/dev/null 2>&1; then
  USE_VERRES=1
  RES_BACKUP="$(mktemp -d)"
  cp -f rsrc_windows_amd64.syso rsrc_windows_386.syso "$RES_BACKUP/"
  restore_res() {
    cp -f "$RES_BACKUP"/rsrc_windows_*.syso . 2>/dev/null || true
    rm -rf "$RES_BACKUP"
  }
  trap restore_res EXIT
  echo "==> 写入版本信息 ${VERSION}"
else
  echo "==> 未找到 windres：exe 属性里不会有版本信息"
fi

# gen_res <arch> <文件说明> <文件名>
gen_res() {
  [[ "$USE_VERRES" == 1 ]] || return 0
  local wr="$WINDRES_X64"
  [[ "$1" == 386 ]] && wr="$WINDRES_X86"
  bash scripts/versionres.sh "$wr" "rsrc_windows_$1.syso" "$VERSION" "$2" "$3"
}

build_arch() {
  local out="$1"
  local arch="$2"
  local cc="$3"
  local tags="$4"
  local tagargs=()
  if [[ -n "$tags" ]]; then
    tagargs=(-tags "$tags")
  fi

  if [[ "$USE_CGO" == 1 && "$USE_FFMPEG" == 1 ]]; then
    local fa=x86_64
    [[ "$arch" == 386 ]] && fa=i686
    local fr="$FFMPEG_ROOT/out-$fa"
    tagargs=(-tags "${tags:+$tags,}ffmpeg")
    CGO_ENABLED=1 CC="$cc" GOARCH="$arch" CGO_CFLAGS="-I$fr/include" \
      CGO_LDFLAGS="-L$fr/lib $(sed -e "s/-lstdc++//; s/-latomic//" "$fr/ldflags.txt") -Wl,-Bstatic -lstdc++ -latomic -Wl,-Bdynamic -static-libgcc" \
      go build "${tagargs[@]}" -trimpath -buildvcs=false -ldflags "$LDFLAGS" -o "$OUT/$out" .
  elif [[ "$USE_CGO" == 1 ]]; then
    CGO_ENABLED=1 CC="$cc" GOARCH="$arch" go build "${tagargs[@]}" -trimpath -buildvcs=false \
      -ldflags "$LDFLAGS" -o "$OUT/$out" .
  else
    CGO_ENABLED=0 GOARCH="$arch" go build "${tagargs[@]}" -trimpath -buildvcs=false \
      -ldflags "$LDFLAGS" -o "$OUT/$out" .
  fi
}

build_variant() {
  local name="$1"
  local tags="$2"
  local desc="$3"

  echo "==> 编译 ${name} (windows/amd64)"
  gen_res amd64 "${desc}，64 位）" "mxpy_rd_${name}_x64_v${VERSION}.exe"
  build_arch "mxpy_rd_${name}_x64_v${VERSION}.exe" amd64 "$CC_X64" "$tags"

  echo "==> 编译 ${name} (windows/386)"
  gen_res 386 "${desc}，32 位）" "mxpy_rd_${name}_x86_v${VERSION}.exe"
  build_arch "mxpy_rd_${name}_x86_v${VERSION}.exe" 386 "$CC_X86" "$tags"
}

build_variant "modern" "modern,production" "墨雪飘影远程（现代界面"
build_variant "host_modern" "modern,hostonly,production" "墨雪飘影远程 被控端（现代界面"

# v1.25 起只打包现代界面；公网服务器在独立仓库 mxpy_rd_server。

cp -f README.md "使用说明.txt" PUBLIC_NETWORK.md "$OUT/" 2>/dev/null || true

echo "==> 完成，输出目录：$OUT"
ls -lh "$OUT"
