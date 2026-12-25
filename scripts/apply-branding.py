#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""把 assets/brand 的 sg 图标与 SgLink 名称应用到各端工程（可重复执行）。"""
import os, re, json, shutil, sys
from PIL import Image

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
B = os.path.join(ROOT, "assets", "brand")
P = lambda *a: os.path.join(ROOT, *a)
png = lambda s: os.path.join(B, "png", f"sg-{s}.png")

def copy(src, dst):
    os.makedirs(os.path.dirname(dst), exist_ok=True)
    shutil.copyfile(src, dst); print("icon ->", os.path.relpath(dst, ROOT))

def patch(path, pairs):
    if not os.path.exists(path): print("skip missing:", path); return
    t = open(path, encoding="utf-8", errors="ignore").read(); n = 0
    for a, b in pairs:
        if a in t: n += t.count(a); t = t.replace(a, b)
    open(path, "w", encoding="utf-8").write(t); print("patch", os.path.relpath(path, ROOT), "replacements:", n)

# ---------- Desktop: macOS ICNS / Windows ICO / Linux PNG ----------
copy(os.path.join(B, "sg.icns"), P("client/apps/desktop/resources/macos/crossdesk.icns"))
copy(os.path.join(B, "sg.ico"),  P("client/apps/desktop/resources/windows/crossdesk.ico"))
for s in (16, 24, 32, 48, 64, 96, 128, 256, 512):
    copy(png(s), P(f"client/apps/desktop/resources/linux/crossdesk_{s}x{s}.png"))
# 托盘/状态图标（单色模板）
svg = '''<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" viewBox="0 0 64 64">
  <text x="32" y="46" text-anchor="middle" font-family="Arial Black, Arial, sans-serif" font-size="40" font-weight="900" fill="#000000">sg</text>
</svg>
'''
open(P("client/apps/desktop/resources/macos/status_item.svg"), "w", encoding="utf-8").write(svg)

# ---------- Android ----------
copy(os.path.join(B, "foreground.png"), P("client/apps/android/app/src/main/res/drawable-nodpi/mobile_brand.png"))
copy(os.path.join(B, "foreground.png"), P("client/apps/android/app/src/main/res/drawable-nodpi/sglink_foreground.png"))
copy(png(1024), P("client/apps/android/app/src/main/res/drawable-nodpi/sglink_brand_1024.png"))
colors = P("client/apps/android/app/src/main/res/values/colors.xml")
if os.path.exists(colors):
    patch(colors, [("</resources>", '    <color name="sglink_icon_background">#0A0F1E</color>\n</resources>')])
else:
    open(colors, "w", encoding="utf-8").write('<resources>\n    <color name="sglink_icon_background">#0A0F1E</color>\n</resources>\n')
patch(P("client/apps/android/app/src/main/res/mipmap-anydpi-v26/ic_launcher.xml"), [
    ('<background android:drawable="@android:color/white" />', '<background android:drawable="@color/sglink_icon_background" />'),
])

# ---------- iOS ----------
copy(png(1024), P("client/apps/ios/CrossDeskMobile/Assets.xcassets/AppIcon.appiconset/SgLinkAppIcon-1024.png"))
os.path.exists(P("client/apps/ios/CrossDeskMobile/Assets.xcassets/AppIcon.appiconset/CrossDeskAppIcon-1024.png")) and os.remove(P("client/apps/ios/CrossDeskMobile/Assets.xcassets/AppIcon.appiconset/CrossDeskAppIcon-1024.png"))
patch(P("client/apps/ios/CrossDeskMobile/Assets.xcassets/AppIcon.appiconset/Contents.json"), [("CrossDeskAppIcon-1024.png", "SgLinkAppIcon-1024.png")])

# ---------- Harmony ----------
copy(png(256), P("client/apps/harmony/AppScope/resources/base/media/app_icon.png"))
copy(png(256), P("client/apps/harmony/entry/src/main/resources/base/media/app_icon.png"))
copy(png(1024), P("client/apps/harmony/entry/src/main/resources/base/media/mobile_brand.png"))

# ---------- Web ----------
copy(png(120), P("apps/web/icons/crossdesk-120-square.png"))
copy(png(152), P("apps/web/icons/crossdesk-152-square.png"))
copy(png(167), P("apps/web/icons/crossdesk-167-square.png"))
copy(png(180), P("apps/web/icons/crossdesk-180-square.png"))
copy(png(180), P("apps/web/icons/crossdesk-180-circle.png"))
copy(png(32),  P("apps/web/favicon-32.png"))
copy(os.path.join(B, "sg.ico"), P("apps/web/favicon.ico"))
copy(png(192), P("apps/web/icons/sglink-192.png"))
copy(png(512), P("apps/web/icons/sglink-512.png"))
# manifest: 追加 192/512
mf = P("apps/web/manifest.json")
if os.path.exists(mf):
    d = json.load(open(mf, encoding="utf-8"))
    icons = [i for i in d.get("icons", []) if "sglink-192" not in i.get("src", "") and "sglink-512" not in i.get("src", "")]
    icons += [{"src": "icons/sglink-192.png", "sizes": "192x192", "type": "image/png"},
              {"src": "icons/sglink-512.png", "sizes": "512x512", "type": "image/png"}]
    d["icons"] = icons
    json.dump(d, open(mf, "w", encoding="utf-8"), ensure_ascii=False, indent=2)
    print("patch manifest icons:", len(icons))

# ---------- 文案：用户可见的 CrossDesk -> SgLink（不碰标识符、不改小写模块名） ----------
TEXT_EXT = {".cpp",".h",".hpp",".cc",".c",".json",".json5",".ets",".ts",".js",".html",".css",".xml",".slint",".plist",".rc",".txt",".py",".sh",".desktop",".md"}
EXCLUDE_DIRS = {"third_party", "deps", "docs", "node_modules", "target", "build", ".git", "assets", "licenses", "LICENSES"}
PAT = re.compile(r"CrossDesk(?![A-Za-z0-9_])")
changed = 0; total = 0
for base in ("client", "apps/web", "services/server"):
    for root, dirs, files in os.walk(P(base)):
        dirs[:] = [d for d in dirs if d not in EXCLUDE_DIRS]
        for f in files:
            if os.path.splitext(f)[1].lower() not in TEXT_EXT: continue
            path = os.path.join(root, f)
            try: t = open(path, encoding="utf-8", errors="ignore").read()
            except Exception: continue
            if "CrossDesk" not in t: continue
            nt = PAT.sub("SgLink", t)
            if nt != t:
                open(path, "w", encoding="utf-8").write(nt); changed += 1
                total += len(PAT.findall(t))
print(f"brand text: {changed} files updated, {total} occurrences")
