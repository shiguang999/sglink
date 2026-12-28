#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# SgLink 规范只读检查（2026-12-25，对应 docs/dev/架构总览与目录规范.md + ADR-0005）。
#
# 检查项：
#   1. workspace 成员 ↔ 目录一致（packages/[<group>/]sglink-<domain> 或 apps/<platform>/rust）、包名、[lints] workspace
#   2. 分层依赖方向（L0→L3）、运行时环、dev-dependency 回边注释
#   3. SPDX 头（packages/**.rs、apps/web-v7 前端、apps/android 代码、scripts 脚本）
#   4. crate README、tests/support 偏差
#   5. docs 四类目录（dev/deploy/usage/ai）/ 命名 / 索引覆盖 / README 链接 / ADR 编号 / 截图编号
#
# 兼容性：macOS 自带 bash 3.2 会把非 ASCII 字节当作变量名的一部分（`$var（` 变成
# `$var（` 未定义变量，set -u 下直接崩）；因此**变量后紧跟中文/全角字符时必须写成
# `${var}`**。已用正则全量检查过本文件。
#
# 用法：
#   ./scripts/check-conventions.sh            # 只读；打印 ERROR/WARN；仅 ERROR 使退出码为 1
#   ./scripts/check-conventions.sh --strict   # WARN 也视为失败（清理 P1/P2 债务后接入 CI）
#   ./scripts/check-conventions.sh --quiet    # 只打印汇总
#
# 退出码：0 通过；1 有 ERROR（或 --strict 下有 WARN）；2 用法错误。
# 本脚本只读：不修改、不移动、不删除任何仓库文件；临时文件在 mktemp 目录，退出即清理。
# 不检查 third_party/（只读参考）。legacy CrossDesk 目录已于 2026-12-27（WP19h）删除。
set -u

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT" || exit 2

STRICT=0
QUIET=0
for arg in "$@"; do
  case "$arg" in
    --strict) STRICT=1 ;;
    --quiet|-q) QUIET=1 ;;
    --help|-h)
      awk 'NR > 1 { if ($0 ~ /^#/) { sub(/^# ?/, ""); print } else { exit } }' "$0"
      exit 0
      ;;
    *)
      printf '未知参数: %s（用 --help 查看用法）\n' "$arg" >&2
      exit 2
      ;;
  esac
done

ERRORS=0
WARNINGS=0
TMP="$(mktemp -d "${TMPDIR:-/tmp}/sglink-conventions.XXXXXX")" || exit 2
trap 'rm -rf "$TMP"' EXIT

err() {
  ERRORS=$((ERRORS + 1))
  printf 'ERROR  %s\n' "$*"
}
warn() {
  WARNINGS=$((WARNINGS + 1))
  [ "$QUIET" = 1 ] || printf 'WARN   %s\n' "$*"
}
info() {
  [ "$QUIET" = 1 ] || printf 'INFO   %s\n' "$*"
}
section() {
  [ "$QUIET" = 1 ] || printf '\n== %s ==\n' "$*"
}

# 枚举 packages/ 下的全部 crate 目录。兼容两种布局：
#   - 平铺：packages/sglink-<domain>
#   - 分组：packages/<group>/sglink-<domain>（v8 目录分层，见 docs/ai/计划-v8-目录分层.md）
# 分组目录本身（packages/core 等）不是 crate，不在枚举结果里。
_crate_dirs() {
  for d in packages/sglink-*/ packages/*/sglink-*/; do
    [ -d "$d" ] || continue
    [ -f "$d/Cargo.toml" ] || continue
    printf '%s\n' "${d%/}"
  done
}

# ---------------------------------------------------------------------------
# 1. workspace / crate 命名 / lint
# ---------------------------------------------------------------------------
section "1. workspace 与 crate 命名"

if [ ! -f Cargo.toml ]; then
  err "找不到根 Cargo.toml（当前目录 ${ROOT}）"
  exit 1
fi

sed -n '/^members[[:space:]]*=[[:space:]]*\[/,/^\]/p' Cargo.toml \
  | grep -o '"[^"]*"' | tr -d '"' | sed 's#/$##' > "$TMP/members"

if [ ! -s "$TMP/members" ]; then
  err "无法从根 Cargo.toml 解析 members（格式变了？请更新本脚本）"
else
  info "workspace members: $(wc -l < "$TMP/members" | tr -d ' ') 个"
fi

if ! grep -q 'unsafe_code[[:space:]]*=[[:space:]]*"deny"' Cargo.toml; then
  err "根 Cargo.toml 缺少 [workspace.lints.rust] unsafe_code = \"deny\""
fi

while IFS= read -r m; do
  [ -n "$m" ] || continue
  if [ ! -d "$m" ]; then
    err "workspace member 目录不存在: $m"
    continue
  fi
  pkg="$(sed -n 's/^name[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "$m/Cargo.toml" 2>/dev/null | head -1)"
  case "$m" in
    packages/*)
      base="$(basename "$m")"
      case "$base" in
        sglink-*) ;;
        *) err "crate 目录不符合 sglink-<domain>: $m" ;;
      esac
      if [ "$pkg" != "$base" ]; then
        err "package.name ($pkg) != 目录名 ($base): $m/Cargo.toml"
      fi
      ;;
    apps/*/rust)
      # 平台 app 内嵌 Rust 入口（L4）：目录固定 apps/<platform>/rust，包名 sglink-<platform>。
      platform="$(printf '%s' "$m" | cut -d/ -f2)"
      expected="sglink-$platform"
      if [ "$pkg" != "$expected" ]; then
        err "平台 app Rust crate 包名应为 ${expected}（实际 ${pkg}）: $m/Cargo.toml"
      fi
      ;;
    *)
      err "workspace member 只能位于 packages/[<group>/]sglink-* 或 apps/<platform>/rust/: $m"
      ;;
  esac
  if ! awk '
      /^\[lints\]/ { f = 1; next }
      /^\[/ { f = 0 }
      f && /^workspace[[:space:]]*=[[:space:]]*true/ { ok = 1 }
      END { exit (ok ? 0 : 1) }
    ' "$m/Cargo.toml"; then
    case "$m" in
      apps/*/rust)
        # 平台 ABI 例外（如 Android NativeActivity 的 #[unsafe(no_mangle)]）：
        # 不继承 workspace lints 时，必须 crate 级 deny(unsafe_code) + 入口定点 allow。
        if [ -f "$m/src/lib.rs" ] \
          && grep -q '^#!\[deny(unsafe_code)\]' "$m/src/lib.rs" \
          && grep -q 'allow(unsafe_code)' "$m/src/lib.rs"; then
          info "平台 app Rust 入口不继承 workspace lints（crate 级 deny + 定点 allow）: $m"
        else
          err "crate 未启用 [lints] workspace = true，且未按平台 ABI 例外写 crate 级 deny + 定点 allow: $m/Cargo.toml"
        fi
        ;;
      *)
        err "crate 未启用 [lints] workspace = true: $m/Cargo.toml"
        ;;
    esac
  fi
done < "$TMP/members"

for d in $(_crate_dirs); do
  if ! grep -qx "$d" "$TMP/members"; then
    err "packages/ 下的目录未加入 workspace members: $d"
  fi
done

# ---------------------------------------------------------------------------
# 2. 分层依赖方向 / 环 / dev 回边
# ---------------------------------------------------------------------------
section "2. 分层与依赖方向"

layer_of() {
  case "$1" in
    sglink-identity|sglink-proto|sglink-authz|sglink-session|sglink-interconnect|sglink-devices) printf '0\n' ;;
    sglink-connect|sglink-transport|sglink-p2p|sglink-rtc|sglink-ble|sglink-link|sglink-flow|sglink-relay) printf '1\n' ;;
    sglink-media|sglink-audio|sglink-input|sglink-stream) printf '2\n' ;;
    sglink-ui|sglink-server|sglink-ffi|sglink-napi|sglink-cli|sglink-control) printf '3\n' ;;
    sglink-android) printf '4\n' ;;
    *) printf '%s\n' '-1' ;;
  esac
}

: > "$TMP/edges"
for d in $(_crate_dirs); do
  [ -f "$d/Cargo.toml" ] || continue
  crate="$(basename "$d")"
  awk -v crate="$crate" '
    /^\[/ {
      sec = $0
      gsub(/^\[+/, "", sec)
      gsub(/\]+[[:space:]]*$/, "", sec)
      kind = "other"
      if (sec == "dependencies" || sec ~ /\.dependencies$/) kind = "runtime"
      else if (sec == "dev-dependencies" || sec ~ /\.dev-dependencies$/) kind = "dev"
      else if (sec == "build-dependencies" || sec ~ /\.build-dependencies$/) kind = "build"
      next
    }
    kind != "other" && /^[A-Za-z0-9_-]+(\.[A-Za-z0-9_-]+)?[[:space:]]*=/ {
      dep = $0
      sub(/[[:space:]]*=.*/, "", dep)
      sub(/\.workspace$/, "", dep)
      if (dep ~ /^sglink-/) print crate, dep, kind, FILENAME, FNR
    }
  ' "$d/Cargo.toml" >> "$TMP/edges"
done

: > "$TMP/edges_runtime"
runtime_edges=0
dev_back_edges=0
while read -r crate dep kind file line; do
  [ -n "$crate" ] || continue
  cl="$(layer_of "$crate")"
  dl="$(layer_of "$dep")"
  if [ "$cl" = "-1" ]; then
    warn "未登记层的 crate: ${crate}（请在脚本 layer_of 与规范 §2.1 补）"
    continue
  fi
  if [ "$dl" = "-1" ]; then
    warn "未登记层的内部依赖: $crate -> ${dep}（$file:${line}）"
    continue
  fi
  if [ "$kind" = "runtime" ]; then
    runtime_edges=$((runtime_edges + 1))
    printf '%s %s\n' "$crate" "$dep" >> "$TMP/edges_runtime"
    if [ "$dl" -gt "$cl" ]; then
      err "依赖方向违规（向上）: $crate(L$cl) -> $dep(L$dl) [运行时]（$file:${line}）"
    fi
  elif [ "$kind" = "dev" ]; then
    if [ "$dl" -gt "$cl" ]; then
      dev_back_edges=$((dev_back_edges + 1))
      start=$((line - 8))
      [ "$start" -lt 1 ] && start=1
      if ! sed -n "${start},${line}p" "$file" | grep -q '#'; then
        warn "dev-dependency 回边缺注释: $crate(L$cl) -> $dep(L$dl)（$file:${line}；请写用途，仅 tests/examples）"
      fi
    fi
  fi
done < "$TMP/edges"
info "运行时内部依赖 $runtime_edges 条；dev 回边 $dev_back_edges 条"

if [ -s "$TMP/edges_runtime" ]; then
  awk '
    { adj[$1] = adj[$1] " " $2; nodes[$1] = 1; nodes[$2] = 1 }
    function dfs(u,   n, i, a, v) {
      color[u] = 1
      n = split(adj[u], a, " ")
      for (i = 1; i <= n; i++) {
        v = a[i]
        if (color[v] == 1) { print u " -> " v; cyc = 1 }
        else if (color[v] != 2) dfs(v)
      }
      color[u] = 2
    }
    END {
      for (u in nodes) if (color[u] != 2) dfs(u)
      exit (cyc ? 1 : 0)
    }
  ' "$TMP/edges_runtime" > "$TMP/cycles" 2>/dev/null || true
  if [ -s "$TMP/cycles" ]; then
    while IFS= read -r c; do
      err "运行时依赖环: $c"
    done < "$TMP/cycles"
  fi
fi

# ---------------------------------------------------------------------------
# 3. SPDX 头
# ---------------------------------------------------------------------------
section "3. SPDX 头"

: > "$TMP/spdx_files"
find packages -type f -name '*.rs' -not -path '*/target/*' -print 2>/dev/null \
  | while IFS= read -r f; do printf '%s|5\n' "$f"; done >> "$TMP/spdx_files"
find apps/web-v7 -type f \( -name '*.js' -o -name '*.mjs' -o -name '*.css' -o -name '*.html' \) -print 2>/dev/null \
  | while IFS= read -r f; do printf '%s|10\n' "$f"; done >> "$TMP/spdx_files"
if [ -d apps/android ]; then
  find apps/android -type f \( -name '*.kt' -o -name '*.kts' -o -name '*.java' -o -name '*.rs' \) \
    -not -path '*/target/*' -not -path '*/.gradle/*' -print 2>/dev/null \
    | while IFS= read -r f; do printf '%s|5\n' "$f"; done >> "$TMP/spdx_files"
fi
find scripts -type f \( -name '*.sh' -o -name '*.py' -o -name '*.ps1' \) -print 2>/dev/null \
  | while IFS= read -r f; do printf '%s|5\n' "$f"; done >> "$TMP/spdx_files"

spdx_total=0
: > "$TMP/spdx_missing"
while IFS='|' read -r f max; do
  [ -n "$f" ] || continue
  spdx_total=$((spdx_total + 1))
  if ! head -n "$max" "$f" | grep -q 'SPDX-License-Identifier:'; then
    printf '%s\n' "$f" >> "$TMP/spdx_missing"
    warn "SPDX 缺失: ${f}（前 $max 行内应有 SPDX-License-Identifier）"
  fi
done < "$TMP/spdx_files"
info "SPDX 检查 $spdx_total 个源文件；缺失 $(wc -l < "$TMP/spdx_missing" | tr -d ' ') 个"

# ---------------------------------------------------------------------------
# 4. crate README / 测试夹具
# ---------------------------------------------------------------------------
section "4. crate README、测试夹具"

missing_readme=0
while IFS= read -r m; do
  [ -n "$m" ] || continue
  case "$m" in
    packages/*) ;;
    *) continue ;;  # 平台 app Rust 入口的文档由 apps/<platform>/README 负责
  esac
  if [ -f "$m/README.md" ]; then
    :
  else
    missing_readme=$((missing_readme + 1))
    warn "crate 缺 README: $m/README.md"
  fi
done < "$TMP/members"
crate_count="$(grep -cE '^packages/([a-z]+/)?sglink-' "$TMP/members" | tr -d ' ')"
info "crate README: $(( crate_count - missing_readme )) 有 / $crate_count 个 packages/[<group>/]sglink-*"

while IFS= read -r d; do
  [ -n "$d" ] || continue
  warn "tests 夹具目录应为 tests/common（现为 support）: $d"
done < <(find packages -type d -name support -path '*/tests/*' 2>/dev/null | sort)

# ---------------------------------------------------------------------------
# 5. docs 分类 / 命名 / 索引 / 链接 / ADR / 截图
# ---------------------------------------------------------------------------
section "5. docs 命名、索引与截图"

# 5.1 分类目录与命名（2026-12-28 重组：docs/{dev,deploy,usage,ai}/ + 资源 design/images/upstream）
#   - docs/ 顶层只允许 README.md；其他 md 必须归入四类目录
#   - 文件名不得含空格；AI 开发文档按类别前缀命名
for f in docs/*.md; do
  [ -f "$f" ] || continue
  base="$(basename "$f")"
  [ "$base" = "README.md" ] && continue
  warn "docs 顶层只允许 README.md（请归入 dev/deploy/usage/ai）: ${base}"
done

while IFS= read -r f; do
  [ -n "$f" ] || continue
  base="$(basename "$f")"
  case "$base" in
    *' '*) warn "docs 文件名含空格: ${f#docs/}" ;;
  esac
done < <(find docs -type f -name '*.md' -not -path 'docs/upstream/*' | sort)

# AI 开发文档的类别前缀（计划/调研/参考/技术方案/技术框架选型/技术选型确认/产品设计 + 参考项目）
for f in docs/ai/*.md; do
  [ -f "$f" ] || continue
  base="$(basename "$f")"
  case "$base" in
    README.md|参考项目.md) ;;
    计划-*|调研-*|参考-*|技术方案-*|技术框架选型-*|技术选型确认-*|产品设计-*) ;;
    *) warn "docs/ai 文件名未归入 AI 文档类别前缀: ${base}（见规范 §4.5）" ;;
  esac
done

# 5.2 调研-* 命名一致性（历史文件只警告，不强制改）
#     - 不以任务编号（T05/T06）开头
#     - 主题须含中文（允许 Android/coturn 等专名开头，如 调研-Android-Rust方案.md）
for f in docs/ai/调研-*.md; do
  [ -f "$f" ] || continue
  base="$(basename "$f")"
  case "$base" in
    调研-T[0-9]*) warn "调研文件名含任务编号（建议 调研-<中文主题>.md）: $base" ;;
  esac
  topic="${base#调研-}"
  if printf '%s\n' "$topic" | grep -qE '^[A-Za-z0-9._-]+$'; then
    warn "调研文件名缺少中文主题（建议 调研-<中文主题>.md）: $base"
  fi
done

# 5.3 索引覆盖（2026-12-28 起按目录分层）：
#   - docs/README.md 索引 dev/deploy/usage/ai 下全部 md（按相对 docs/ 的路径，含 dev/adr、dev/protocol）
#   - docs/ai/archive/*.md 由 docs/ai/archive/README.md 索引（按文件名）
#   - docs/upstream/ 是上游只读资源，不要求索引
while IFS= read -r f; do
  [ -n "$f" ] || continue
  rel="${f#docs/}"
  [ "$rel" = "README.md" ] && continue
  if ! grep -qF "$rel" docs/README.md; then
    warn "docs/README.md 未索引: ${rel}"
  fi
done < <(find docs/dev docs/deploy docs/usage docs/ai -type f -name '*.md' -not -path 'docs/ai/archive/*' | sort)

if [ -f docs/ai/archive/README.md ]; then
  if ! grep -qF 'ai/archive/README.md' docs/README.md; then
    warn "docs/README.md 未索引: ai/archive/README.md"
  fi
  while IFS= read -r f; do
    [ -n "$f" ] || continue
    base="$(basename "$f")"
    [ "$base" = "README.md" ] && continue
    if ! grep -qF "$base" docs/ai/archive/README.md; then
      warn "docs/ai/archive/README.md 未索引: ${base}"
    fi
  done < <(find docs/ai/archive -type f -name '*.md' | sort)
else
  err "缺少 docs/ai/archive/README.md（归档索引）"
fi

# 5.4 docs/README.md 相对链接可达
if [ -f docs/README.md ]; then
  grep -oE '\]\([^)]+\)' docs/README.md | sed -E 's/^\]\(//; s/\)$//' | while IFS= read -r target; do
    case "$target" in
      http://*|https://*|mailto:*|\#*) continue ;;
    esac
    path="${target%%#*}"
    [ -n "$path" ] || continue
    if [ ! -e "docs/$path" ]; then
      printf 'BROKEN|%s\n' "$target" >> "$TMP/broken_links"
    fi
  done
  if [ -s "$TMP/broken_links" ]; then
    while IFS='|' read -r _ target; do
      err "docs/README.md 链接失效: $target"
    done < "$TMP/broken_links"
  fi
fi

# 5.5 docs/README.md 截图计数与实际一致
live_count="$(find docs/design/live -maxdepth 1 -type f \( -name '*.png' -o -name '*.jpg' -o -name '*.jpeg' \) 2>/dev/null | wc -l | tr -d ' ')"
claim="$(grep -oE '运行截图 [0-9]+ 张' docs/README.md 2>/dev/null | grep -oE '[0-9]+' | head -1)"
if [ -n "$claim" ] && [ "$claim" != "$live_count" ]; then
  warn "docs/README.md 截图计数 $claim != docs/design/live 实际 $live_count"
fi
info "docs/design/live 截图 $live_count 张"

# 5.6 ADR 编号
: > "$TMP/adr_nums"
for f in docs/dev/adr/*.md; do
  [ -f "$f" ] || continue
  base="$(basename "$f")"
  case "$base" in
    0000-template.md) continue ;;
  esac
  if ! printf '%s\n' "$base" | grep -qE '^[0-9]{4}-.+\.md$'; then
    err "ADR 文件名不符合 NNNN-<主题>.md: $base"
    continue
  fi
  printf '%s\n' "${base%%-*}" >> "$TMP/adr_nums"
done
dup_adr="$(sort "$TMP/adr_nums" | uniq -d)"
if [ -n "$dup_adr" ]; then
  while IFS= read -r n; do
    [ -n "$n" ] && err "ADR 编号重复: $n"
  done <<< "$dup_adr"
fi
info "ADR 编号: $(sort "$TMP/adr_nums" | tr '\n' ' ')"

# 5.7 截图编号：格式、重复、缺号
: > "$TMP/shot_nums"
for f in docs/design/live/*; do
  [ -f "$f" ] || continue
  base="$(basename "$f")"
  if ! printf '%s\n' "$base" | grep -qE '^[0-9]{2}-[a-z0-9-]+\.(png|jpg|jpeg)$'; then
    warn "截图命名应为 NN-<英文kebab>.png: design/live/$base"
    continue
  fi
  printf '%s\n' "${base%%-*}" >> "$TMP/shot_nums"
done
dup_shots="$(sort "$TMP/shot_nums" | uniq -d)"
if [ -n "$dup_shots" ]; then
  while IFS= read -r n; do
    [ -n "$n" ] && err "截图编号重复: design/live/$n-*"
  done <<< "$dup_shots"
fi
if [ -s "$TMP/shot_nums" ]; then
  sort -n "$TMP/shot_nums" > "$TMP/shot_sorted"
  # 已登记历史缺号：编号只增不改、缺号不回头补。列表的唯一来源是 docs/README.md
  # 的 `<!-- shot-gaps: NN NN … -->` 标记（删/增截图后改那一行即可，本脚本自动读取，
  # 无需再改脚本；原先是写死的「仅 40」，2026-12-27 WP19c 精简后改为可维护列表）。
  # 找不到标记时退回「仅 40」（旧行为兜底）。
  shot_gaps="$(grep -oE '<!-- shot-gaps:[0-9 ]+-->' docs/README.md 2>/dev/null | grep -oE '[0-9]{2}' | tr '\n' ' ')"
  [ -n "$shot_gaps" ] || shot_gaps="40"
  gaps="$(awk -v reg="$shot_gaps" '
    BEGIN { n = split(reg, a, " "); for (k = 1; k <= n; k++) if (a[k] != "") registered[a[k] + 0] = 1 }
    NR == 1 { prev = $1 - 1 }
    { for (i = prev + 1; i < $1; i++) if (!(i in registered)) printf "%02d ", i; prev = $1 }
    END { print "" }
  ' "$TMP/shot_sorted")"
  if [ -n "${gaps// /}" ]; then
    warn "docs/design/live 截图编号不连续（未登记缺号；补图或到 docs/README.md 的 shot-gaps 登记）: $gaps"
  fi
  max_shot="$(tail -1 "$TMP/shot_sorted")"
  info "截图最大编号 ${max_shot}；下一张用 $(printf '%02d' $((10#$max_shot + 1)))"
fi

# ---------------------------------------------------------------------------
# 汇总
# ---------------------------------------------------------------------------
printf '\n== 汇总 ==\n'
printf 'ERROR: %d  WARN: %d  （--strict %s）\n' "$ERRORS" "$WARNINGS" "$([ "$STRICT" = 1 ] && echo '开' || echo '关')"
if [ "$ERRORS" -gt 0 ]; then
  printf '结果：失败（存在 ERROR）\n'
  exit 1
fi
if [ "$STRICT" = 1 ] && [ "$WARNINGS" -gt 0 ]; then
  printf '结果：失败（--strict 下有 WARN；先清 P1/P2 债务，见 docs/ai/调研-目录清理清单.md）\n'
  exit 1
fi
if [ "$WARNINGS" -gt 0 ]; then
  printf '结果：通过（有 WARN；清理后可用 --strict 接入 CI）\n'
else
  printf '结果：通过\n'
fi
exit 0
