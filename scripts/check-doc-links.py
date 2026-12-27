#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""SgLink 文档相对链接检查（只读）。

遍历 docs/**/*.md（排除 docs/upstream/），提取 markdown 链接/图片的相对路径并检查存在性。
同时检查根 README.md 的链接（以其所在目录为基准）。

用法：
  python3 scripts/check-doc-links.py            # 打印断链并汇总
  python3 scripts/check-doc-links.py --verbose  # 同时打印已检查的链接数
退出码：0 无断链；1 有断链；2 用法错误。
"""
from __future__ import annotations

import re
import sys
from pathlib import Path
from urllib.parse import unquote

ROOT = Path(__file__).resolve().parent.parent
LINK_RE = re.compile(r"!?\[[^\]]*\]\(([^)]+)\)")


def strip_target(raw: str) -> str | None:
    """把一个 markdown 链接目标规范化为本地相对路径；外部链接返回 None。"""
    target = raw.strip()
    if target.startswith("<") and ">" in target:
        target = target[1 : target.index(">")]
    else:
        # 去掉可选标题：`path "title"`
        target = target.split(" ", 1)[0]
    if not target:
        return None
    low = target.lower()
    if low.startswith(("http://", "https://", "mailto:", "tel:", "data:", "javascript:")):
        return None
    if target.startswith("#"):
        return None
    target = target.split("#", 1)[0].split("?", 1)[0]
    if not target:
        return None
    return unquote(target)


def check_file(md: Path) -> tuple[int, list[str]]:
    text = md.read_text(encoding="utf-8", errors="replace")
    # 去掉 fenced code block，避免把示例代码里的链接当成真链接
    text = re.sub(r"```.*?```", "", text, flags=re.S)
    text = re.sub(r"~~~.*?~~~", "", text, flags=re.S)
    count = 0
    broken: list[str] = []
    for m in LINK_RE.finditer(text):
        target = strip_target(m.group(1))
        if target is None:
            continue
        count += 1
        candidate = (md.parent / target).resolve()
        if not candidate.exists():
            broken.append(f"{md.relative_to(ROOT)} -> {m.group(1).strip()}")
    return count, broken


def main() -> int:
    verbose = "--verbose" in sys.argv[1:]
    unknown = [a for a in sys.argv[1:] if a != "--verbose"]
    if unknown:
        print(f"未知参数: {unknown[0]}", file=sys.stderr)
        return 2

    files = sorted((ROOT / "docs").rglob("*.md"))
    files = [f for f in files if "upstream" not in f.relative_to(ROOT / "docs").parts]
    root_readme = ROOT / "README.md"
    if root_readme.exists():
        files.append(root_readme)

    total_links = 0
    broken: list[str] = []
    for md in files:
        n, b = check_file(md)
        total_links += n
        broken.extend(b)

    if verbose:
        print(f"检查 {len(files)} 个 markdown 文件，{total_links} 个相对链接")
    if broken:
        for item in broken:
            print(f"BROKEN  {item}")
    print(f"断链: {len(broken)}（检查 {len(files)} 个文件 / {total_links} 个相对链接）")
    return 1 if broken else 0


if __name__ == "__main__":
    raise SystemExit(main())
