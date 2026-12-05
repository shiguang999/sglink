#!/usr/bin/env bash
# 生成带版本信息的 Windows 资源（.syso）：清单 + 图标 + VERSIONINFO。
# 用法：scripts/versionres.sh <windres> <输出.syso> <版本号> <文件说明> <原始文件名> [带图标和清单:1/0]
# 资源编号与 rsrc 生成的一致：清单 1，图标组 2（界面用 NewIconFromResourceId(2) 加载）。
set -euo pipefail
WINDRES="$1"; OUTFILE="$2"; VERSION="$3"; DESC="$4"; ORIG="$5"; APPRES="${6:-1}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"

IFS=. read -r V1 V2 V3 V4 _ <<<"${VERSION%%[-+]*}.0.0.0.0"
V1=$((10#${V1:-0})); V2=$((10#${V2:-0})); V3=$((10#${V3:-0})); V4=$((10#${V4:-0}))
YEAR="$(date +%Y)"

RC="$(mktemp --suffix=.rc)"
trap 'rm -f "$RC"' EXIT
{
  echo '#pragma code_page(65001)'
  if [[ "$APPRES" == 1 ]]; then
    echo "1 24 \"$ROOT/app.manifest\""
    echo "2 ICON \"$ROOT/app.ico\""
  fi
  cat <<RC
1 VERSIONINFO
FILEVERSION $V1,$V2,$V3,$V4
PRODUCTVERSION $V1,$V2,$V3,$V4
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "080404b0"
    BEGIN
      VALUE "CompanyName", "cnskis"
      VALUE "FileDescription", "$DESC"
      VALUE "FileVersion", "$VERSION"
      VALUE "InternalName", "${ORIG%.exe}"
      VALUE "LegalCopyright", "Copyright (C) $YEAR cnskis"
      VALUE "OriginalFilename", "$ORIG"
      VALUE "ProductName", "墨雪飘影远程"
      VALUE "ProductVersion", "$VERSION"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x804, 1200
  END
END
RC
} >"$RC"
"$WINDRES" -c 65001 -O coff -i "$RC" -o "$OUTFILE"
