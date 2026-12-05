//go:build windows

package ui

import (
	"github.com/lxn/walk"
	"github.com/lxn/win"
)

// About (v1.29): product, author, links, version and the open-source
// components the program is built from.
const (
	aboutName     = "墨雪飘影远程"
	aboutAuthor   = "墨雪飘影"
	aboutGitHub   = "https://github.com/mxpyrd/mxpyrd_windows"
	aboutSite     = "https://rd.mxpy.cn"
	aboutVulnLink = "https://v.mxpy.cn"
)

const aboutNotices = `本程序使用了以下开源组件，感谢它们的作者和社区：

FFmpeg（编解码、MP4 封装、D3D11VA 硬件解码）—— LGPL-2.1+ / GPL-2.0+（本构建启用 GPL）
  https://ffmpeg.org
x264（H.264 软件编码）—— GPL-2.0+
  https://www.videolan.org/developers/x264.html
dav1d（AV1 软件解码）—— BSD-2-Clause
  https://code.videolan.org/videolan/dav1d
Opus（声音编码）—— BSD-3-Clause
  https://opus-codec.org
oneVPL / libvpl（Intel Quick Sync）—— MIT
  https://github.com/intel/libvpl
nv-codec-headers（NVIDIA NVENC 接口）—— MIT
  https://github.com/FFmpeg/nv-codec-headers
AMF（AMD 硬件编码接口）—— MIT
  https://github.com/GPUOpen-LibrariesAndSDKs/AMF
lxn/walk、lxn/win（Windows 界面）—— BSD-3-Clause
  https://github.com/lxn/walk
pion/ice、pion/stun 等（P2P 打洞）—— MIT
  https://github.com/pion
xtaci/kcp-go（可靠传输）—— MIT
  https://github.com/xtaci/kcp-go
klauspost/reedsolomon（纠错码）—— MIT
  https://github.com/klauspost/reedsolomon
golang.org/x/sys 等 —— BSD-3-Clause
Virtual Display Driver（虚拟显示器）—— MIT
  https://github.com/VirtualDrivers/Virtual-Display-Driver
Go 语言及标准库 —— BSD-3-Clause
  https://go.dev

借鉴了思路（未复制代码）：RustDesk、Sunshine / Moonlight、Parsec、CrossDesk。
各组件许可证全文见其项目主页；本程序完整源代码见 GitHub。`

func (a *App) openAbout() {
	if Headless && OpenAboutHook != nil {
		go OpenAboutHook()
		return
	}
	dlg, err := walk.NewDialog(a.mw)
	if err != nil {
		return
	}
	defer dlg.Dispose()
	_ = dlg.SetTitle("关于 " + aboutName)
	_ = dlg.SetSize(walk.Size{Width: 620, Height: 560})
	if a.bodyFont != nil {
		dlg.SetFont(a.bodyFont)
	}
	layout := walk.NewVBoxLayout()
	_ = layout.SetMargins(walk.Margins{HNear: 14, VNear: 12, HFar: 14, VFar: 12})
	_ = layout.SetSpacing(6)
	_ = dlg.SetLayout(layout)

	if icon, err := walk.NewIconFromResourceId(2); err == nil {
		_ = dlg.SetIcon(icon)
	}
	head, _ := walk.NewComposite(dlg)
	hl := walk.NewHBoxLayout()
	_ = hl.SetMargins(walk.Margins{})
	_ = hl.SetSpacing(10)
	_ = head.SetLayout(hl)
	title, _ := walk.NewLabel(head)
	_ = title.SetText(aboutName)
	if f, err := walk.NewFont("Microsoft YaHei UI", 16, walk.FontBold); err == nil {
		title.SetFont(f)
	}
	_, _ = walk.NewHSpacer(head)

	grid, _ := walk.NewComposite(dlg)
	gl := walk.NewGridLayout()
	_ = gl.SetMargins(walk.Margins{})
	_ = gl.SetSpacing(4)
	_ = grid.SetLayout(gl)
	row := 0
	addText := func(label, value string) {
		l, _ := walk.NewLabel(grid)
		_ = l.SetText(label)
		v, _ := walk.NewLabel(grid)
		_ = v.SetText(value)
		_ = gl.SetRange(l, walk.Rectangle{X: 0, Y: row, Width: 1, Height: 1})
		_ = gl.SetRange(v, walk.Rectangle{X: 1, Y: row, Width: 2, Height: 1})
		row++
	}
	addLink := func(label, url string) {
		// A read-only box (selectable, copyable) and an 打开 button: walk's
		// link label has no width of its own and wraps after every
		// character inside a grid.
		l, _ := walk.NewLabel(grid)
		_ = l.SetText(label)
		v, _ := walk.NewLineEdit(grid)
		_ = v.SetText(url)
		_ = v.SetReadOnly(true)
		b, _ := walk.NewPushButton(grid)
		_ = b.SetText("打开")
		b.Clicked().Attach(func() { _ = openPath(url) })
		_ = gl.SetRange(l, walk.Rectangle{X: 0, Y: row, Width: 1, Height: 1})
		_ = gl.SetRange(v, walk.Rectangle{X: 1, Y: row, Width: 1, Height: 1})
		_ = gl.SetRange(b, walk.Rectangle{X: 2, Y: row, Width: 1, Height: 1})
		row++
	}
	addText("版本：", "v"+a.version)
	addText("作者：", aboutAuthor)
	addLink("官网：", aboutSite)
	addLink("GitHub 地址：", aboutGitHub)
	addLink("漏洞报告：", aboutVulnLink)

	nl, _ := walk.NewLabel(dlg)
	_ = nl.SetText("开源组件声明：")
	box, err := walk.NewTextEditWithStyle(dlg, win.WS_VSCROLL)
	if err == nil {
		_ = box.SetReadOnly(true)
		_ = box.SetText(crlf(aboutNotices))
		box.SetCompactHeight(false)
		_ = layout.SetStretchFactor(box, 1)
	}

	bar, _ := walk.NewComposite(dlg)
	bl := walk.NewHBoxLayout()
	_ = bl.SetMargins(walk.Margins{})
	_ = bar.SetLayout(bl)
	_, _ = walk.NewHSpacer(bar)
	ok, _ := walk.NewPushButton(bar)
	_ = ok.SetText("关闭")
	ok.Clicked().Attach(func() { dlg.Accept() })
	_ = dlg.SetDefaultButton(ok)
	// Focus 关闭, not the first box (walk would select its whole text).
	dlg.Starting().Attach(func() { _ = ok.SetFocus() })
	_ = dlg.SetCancelButton(ok)
	// Size after the content exists (walk sizes a dialog to its content's
	// minimum otherwise).
	_ = dlg.SetMinMaxSize(walk.Size{Width: 620, Height: 540}, walk.Size{})
	_ = dlg.SetSize(walk.Size{Width: 620, Height: 560})
	dlg.Run()
}

func crlf(s string) string {
	out := make([]byte, 0, len(s)+64)
	for i := 0; i < len(s); i++ {
		if s[i] == '\n' && (i == 0 || s[i-1] != '\r') {
			out = append(out, '\r')
		}
		out = append(out, s[i])
	}
	return string(out)
}
