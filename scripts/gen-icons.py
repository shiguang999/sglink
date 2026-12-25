#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""SgLink 品牌图标生成器（sg 主题）。

用法：python3 scripts/gen-icons.py
输出：assets/brand/（SVG + 各尺寸 PNG + ICO + ICNS）与 assets/brand/foreground.png（自适应图标前景）
"""
import os, subprocess, tempfile, shutil
from PIL import Image, ImageDraw, ImageFont, ImageFilter

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "assets", "brand")
FONT_BOLD = "/System/Library/Fonts/Supplemental/Arial Black.ttf"
FONT_FALLBACK = "/System/Library/Fonts/Supplemental/Arial Bold.ttf"
SIZES = [1024, 512, 384, 256, 192, 180, 167, 152, 144, 128, 120, 96, 80, 76, 72, 64, 60, 58, 48, 40, 32, 29, 24, 20, 16]

def font(size):
    path = FONT_BOLD if os.path.exists(FONT_BOLD) else FONT_FALLBACK
    return ImageFont.truetype(path, size)

def rounded_mask(w, radius):
    m = Image.new("L", (w, w), 0)
    ImageDraw.Draw(m).rounded_rectangle([0, 0, w - 1, w - 1], radius=radius, fill=255)
    return m

def draw_master(w=1024, mono=False, transparent_bg=False):
    s = 4  # supersample
    W = w * s
    base = Image.new("RGBA", (W, W), (0, 0, 0, 0))
    if not transparent_bg and not mono:
        # 背景渐变（深海军蓝 -> 深青）
        bg = Image.new("RGBA", (W, W))
        top, bot = (8, 13, 28), (14, 24, 46)
        d = ImageDraw.Draw(bg)
        for y in range(W):
            t = y / (W - 1)
            d.line([(0, y), (W, y)], fill=tuple(int(top[i] + (bot[i] - top[i]) * t) for i in range(3)) + (255,))
        base.alpha_composite(bg)
        # 中央青色光晕
        glow = Image.new("RGBA", (W, W), (0, 0, 0, 0))
        ImageDraw.Draw(glow).ellipse([W*0.10, W*0.16, W*0.90, W*0.86], fill=(34, 211, 238, 64))
        base.alpha_composite(glow.filter(ImageFilter.GaussianBlur(W * 0.07)))
        # 互链圆环（设备互联隐喻）
        rings = Image.new("RGBA", (W, W), (0, 0, 0, 0))
        rd = ImageDraw.Draw(rings)
        bw = int(W * 0.030)
        rd.rounded_rectangle([W*0.16, W*0.40, W*0.50, W*0.72], radius=int(W*0.15), outline=(34, 211, 238, 120), width=bw)
        rd.rounded_rectangle([W*0.50, W*0.34, W*0.84, W*0.66], radius=int(W*0.15), outline=(139, 92, 246, 120), width=bw)
        base.alpha_composite(rings)
    # "sg" 字标
    if mono:
        color = (255, 255, 255, 255)
        text = "sg"
        f = font(int(W * 0.62))
        layer = Image.new("RGBA", (W, W), (0, 0, 0, 0))
        d = ImageDraw.Draw(layer)
        bbox = d.textbbox((0, 0), text, font=f)
        tw, th = bbox[2] - bbox[0], bbox[3] - bbox[1]
        d.text(((W - tw) / 2 - bbox[0], (W - th) / 2 - bbox[1]), text, font=f, fill=color)
    else:
        text = "sg"
        f = font(int(W * 0.56))
        layer = Image.new("RGBA", (W, W), (0, 0, 0, 0))
        d = ImageDraw.Draw(layer)
        bbox = d.textbbox((0, 0), text, font=f)
        tw, th = bbox[2] - bbox[0], bbox[3] - bbox[1]
        x = (W - tw) / 2 - bbox[0]
        y = (W - th) / 2 - bbox[1] - W * 0.02
        # 阴影 + 白色字标
        d.text((x + W*0.008, y + W*0.012), text, font=f, fill=(0, 0, 0, 120))
        d.text((x, y), text, font=f, fill=(255, 255, 255, 255))
    base.alpha_composite(layer)
    if not transparent_bg and not mono:
        base = Image.composite(base, Image.new("RGBA", (W, W), (0, 0, 0, 0)), rounded_mask(W, int(W * 0.225)))
    return base.resize((w, w), Image.LANCZOS)

def main():
    os.makedirs(OUT, exist_ok=True)
    png_dir = os.path.join(OUT, "png"); os.makedirs(png_dir, exist_ok=True)
    master = draw_master(1024)
    master.save(os.path.join(OUT, "sg-1024.png"))
    for s in SIZES:
        im = draw_master(s) if s <= 128 else master.resize((s, s), Image.LANCZOS)
        im.save(os.path.join(png_dir, f"sg-{s}.png"))
    # 自适应图标前景（透明底，白色 sg + 圆环，安全区内）
    fg = draw_master(1024, transparent_bg=True)
    fg.save(os.path.join(OUT, "foreground.png"))
    # 托盘/模板图标（单色白，透明底）
    draw_master(64, mono=True, transparent_bg=True).save(os.path.join(OUT, "tray-64.png"))
    # ICO
    ico_sizes = [16, 24, 32, 48, 64, 128, 256]
    imgs = [Image.open(os.path.join(png_dir, f"sg-{s}.png")) for s in ico_sizes]
    imgs[0].save(os.path.join(OUT, "sg.ico"), sizes=[(s, s) for s in ico_sizes], append_images=imgs[1:])
    # ICNS
    iconset = os.path.join(OUT, "sg.iconset"); shutil.rmtree(iconset, ignore_errors=True); os.makedirs(iconset)
    icns_map = {16:"16x16", 32:"16x16@2x", 64:"32x32@2x", 128:"128x128", 256:"128x128@2x", 512:"256x256@2x", 1024:"512x512@2x"}
    for s, name in icns_map.items():
        src = os.path.join(png_dir, f"sg-{s}.png")
        if not os.path.exists(src): src = os.path.join(OUT, "sg-1024.png")
        Image.open(src).save(os.path.join(iconset, f"icon_{name}.png"))
    # 512/1024 需要 256x256 / 512x512 常规项
    for s, name in {512:"256x256", 1024:"512x512"}.items():
        src = os.path.join(png_dir, f"sg-{s}.png")
        if os.path.exists(src): shutil.copyfile(src, os.path.join(iconset, f"icon_{name}.png"))
    try:
        subprocess.run(["iconutil", "-c", "icns", iconset, "-o", os.path.join(OUT, "sg.icns")], check=True)
    except Exception as e:
        print("iconutil failed:", e)
    # SVG（手写矢量，便于后续微调）
    svg = '''<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024">
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#080D1C"/><stop offset="1" stop-color="#0E182E"/>
    </linearGradient>
    <radialGradient id="glow" cx="0.5" cy="0.5" r="0.42">
      <stop offset="0" stop-color="#22D3EE" stop-opacity="0.30"/><stop offset="1" stop-color="#22D3EE" stop-opacity="0"/>
    </radialGradient>
  </defs>
  <rect x="0" y="0" width="1024" height="1024" rx="230" fill="url(#bg)"/>
  <rect x="0" y="0" width="1024" height="1024" rx="230" fill="url(#glow)"/>
  <rect x="164" y="410" width="348" height="328" rx="150" fill="none" stroke="#22D3EE" stroke-opacity="0.55" stroke-width="30"/>
  <rect x="512" y="346" width="348" height="328" rx="150" fill="none" stroke="#8B5CF6" stroke-opacity="0.55" stroke-width="30"/>
  <text x="512" y="640" text-anchor="middle" font-family="Arial Black, Arial, Helvetica, sans-serif" font-size="560" font-weight="900" fill="#FFFFFF">sg</text>
</svg>
'''
    open(os.path.join(OUT, "sg-icon.svg"), "w", encoding="utf-8").write(svg)
    print("generated:", len(os.listdir(png_dir)), "png sizes ->", OUT)

if __name__ == "__main__":
    main()
