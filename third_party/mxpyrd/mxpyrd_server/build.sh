#!/usr/bin/env bash
# Build mxpyrd-server for Linux and Windows into dist/, with versioned names.
# Usage: ./build.sh [version]
set -euo pipefail
cd "$(dirname "$0")"
VER=${1:-1.4.0}
OUT=dist
rm -rf "$OUT"
mkdir -p "$OUT"
LDFLAGS="-s -w -X main.version=$VER"
for t in linux/amd64 linux/arm64 linux/386 windows/amd64 windows/386; do
  os=${t%/*}; arch=${t#*/}
  ext=""; [ "$os" = windows ] && ext=".exe"
  name="mxpyrd-server-${os}-${arch}_v${VER}${ext}"
  echo "构建 $name"
  CGO_ENABLED=0 GOOS=$os GOARCH=$arch go build -trimpath -buildvcs=false -ldflags "$LDFLAGS" -o "$OUT/$name" ./cmd/mxpyrd-server
done
cp mxpyrd-server.conf.example "$OUT/mxpyrd-server.conf.example"
cp README.md "$OUT/README.md"
(cd "$OUT" && sha256sum mxpyrd-server-* > SHA256SUMS.txt)
ls -la "$OUT"
