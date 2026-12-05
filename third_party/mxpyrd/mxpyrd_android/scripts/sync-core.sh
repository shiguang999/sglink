#!/bin/bash
# Copies the shared Go packages from the desktop repo (mxpy_rd) into core/internal.
# Usage: scripts/sync-core.sh /path/to/mxpy_rd
# core/internal/session/client_mobile.go is mobile-only and is kept.
set -euo pipefail
SRC=${1:?path to mxpy_rd checkout}
cd "$(dirname "$0")/../core/internal"
cp session/client_mobile.go /tmp/client_mobile.go
for p in session transport hostnet dgram audio; do rm -rf "$p"; cp -r "$SRC/internal/$p" .; done
cp /tmp/client_mobile.go session/
echo "synced from $(cd "$SRC" && git describe --tags --always 2>/dev/null || echo unknown)" > ../CORE_SOURCE
cd .. && go mod tidy && go test ./mobile/
