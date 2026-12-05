//go:build windows

package ui

import (
	"fmt"
	"os"
	"strings"
	"time"
	"unsafe"

	"github.com/lxn/walk"
	"github.com/lxn/win"

	"mxpyrd/internal/hostnet"
	"mxpyrd/internal/session"
)

// Host side of v1.18 (borrowed from RustDesk): an accept / reject prompt
// for each new connection when [host] require_accept is on, and a small
// always-on-top panel in the bottom-right corner while someone is connected,
// showing who, for how long, a 只看不控 switch and a 断开 button.

// viewerInfo is what this computer tells a host that asks its user to
// accept: our own ID (when public connections are on) and computer name.
func (a *App) viewerInfo() session.ViewerInfo {
	v := session.ViewerInfo{}
	if a.publicEnabled() && a.net.room != "" {
		v.ID = hostnet.FormatID(a.net.room)
	}
	if name, err := os.Hostname(); err == nil {
		v.Name = name
	}
	return v
}

// whoText is the viewer as shown to the host's user.
func whoText(v session.ViewerInfo, remote string) string {
	parts := []string{}
	if v.ID != "" {
		parts = append(parts, "ID "+v.ID)
	}
	if v.Name != "" {
		parts = append(parts, v.Name)
	}
	addr := describeRemote(remote)
	if len(parts) == 0 {
		return addr
	}
	return strings.Join(parts, " · ") + "\n" + addr
}

// approveConnection runs on the host's connection goroutine and waits for
// the prompt on the UI thread.
func (a *App) approveConnection(req session.ApproveRequest) session.ApproveResult {
	res := make(chan session.ApproveResult, 1)
	a.mw.Synchronize(func() { a.showApprovePrompt(req, res) })
	select {
	case r := <-res:
		return r
	case <-req.Cancel:
		return session.ApproveTimedOut
	}
}

// showApprovePrompt opens the prompt window (centred, on top) with a
// countdown; the window closes itself on an answer, on timeout and when the
// viewer gives up.
func (a *App) showApprovePrompt(req session.ApproveRequest, res chan<- session.ApproveResult) {
	answer := func(r session.ApproveResult) {
		select {
		case res <- r:
		default:
		}
	}
	mw, err := walk.NewMainWindow()
	if err != nil {
		answer(session.ApproveReject)
		return
	}
	_ = mw.SetTitle("远程协助 · 连接请求")
	if icon, err := walk.NewIconFromResourceId(2); err == nil {
		_ = mw.SetIcon(icon)
	}
	mw.ToolBar().SetVisible(false)
	mw.StatusBar().SetVisible(false)
	h := 230
	if req.SetAudio != nil {
		h += 26
	}
	_ = mw.SetSize(walk.Size{Width: 420, Height: h})
	if a.bodyFont != nil {
		mw.SetFont(a.bodyFont)
	}
	layout := walk.NewVBoxLayout()
	_ = layout.SetMargins(walk.Margins{HNear: 16, VNear: 14, HFar: 16, VFar: 12})
	_ = layout.SetSpacing(8)
	_ = mw.SetLayout(layout)

	what := "请求远程控制本机"
	if req.Files {
		what = "请求与本机传输文件"
	}
	title, _ := walk.NewLabel(mw)
	title.SetText(what)
	if f, err := walk.NewFont(fontFamilyOr(a.theme.fontFamily), 11, walk.FontBold); err == nil {
		title.SetFont(f)
	}
	who, _ := walk.NewLabel(mw)
	who.SetText(whoText(req.Viewer, req.Remote))
	count, _ := walk.NewLabel(mw)
	count.SetTextColor(colorIdle)
	// v1.19: whether this viewer may hear this computer (default from
	// 「允许对方听到本机声音」), like RustDesk's per-connection permission.
	var audioCB *walk.CheckBox
	if req.SetAudio != nil {
		arow, _ := walk.NewComposite(mw)
		al := walk.NewHBoxLayout()
		_ = al.SetMargins(walk.Margins{})
		_ = arow.SetLayout(al)
		audioCB, _ = walk.NewCheckBox(arow)
		audioCB.SetText("允许对方听到本机声音")
		audioCB.SetChecked(req.Audio)
		_, _ = walk.NewHSpacer(arow)
	}
	_, _ = walk.NewVSpacer(mw)

	btns, _ := walk.NewComposite(mw)
	bl := walk.NewHBoxLayout()
	_ = bl.SetMargins(walk.Margins{})
	_ = bl.SetSpacing(8)
	_ = btns.SetLayout(bl)
	_, _ = walk.NewHSpacer(btns)
	accept, _ := walk.NewPushButton(btns)
	accept.SetText("接受")
	_ = accept.SetMinMaxSize(walk.Size{Width: 90}, walk.Size{Width: 120})
	reject, _ := walk.NewPushButton(btns)
	reject.SetText("拒绝")
	_ = reject.SetMinMaxSize(walk.Size{Width: 90}, walk.Size{Width: 120})

	done := false
	ui := &approveUI{mw: mw, title: what, who: whoText(req.Viewer, req.Remote), count: count, audioCB: audioCB, accept: accept, reject: reject}
	a.approve = ui
	finish := func(r session.ApproveResult) {
		if done {
			return
		}
		done = true
		answer(r)
		if a.approve == ui {
			a.approve = nil
		}
		mw.Close()
	}
	update := func() {
		left := int(time.Until(req.Deadline).Round(time.Second).Seconds())
		if left < 0 {
			left = 0
		}
		count.SetText(fmt.Sprintf("%d 秒内不接受将自动拒绝", left))
	}
	update()
	accept.Clicked().Attach(func() {
		if audioCB != nil && req.SetAudio != nil {
			req.SetAudio(audioCB.Checked())
		}
		finish(session.ApproveAccept)
	})
	reject.Clicked().Attach(func() { finish(session.ApproveReject) })
	mw.Closing().Attach(func(canceled *bool, reason walk.CloseReason) {
		if a.approve == ui {
			a.approve = nil
		}
		if !done {
			done = true
			answer(session.ApproveReject)
		}
	})
	go func() {
		t := time.NewTicker(time.Second)
		defer t.Stop()
		for {
			select {
			case <-req.Cancel:
				mw.Synchronize(func() {
					if !done {
						done = true
						mw.Close()
					}
				})
				return
			case <-t.C:
				mw.Synchronize(func() {
					if !done {
						update()
					}
				})
			}
		}
	}()

	if a.theme.modern {
		applyFontTree(mw, a.bodyFont)
		title.SetFont(a.titleFont)
	}
	if Headless && ApproveHook != nil {
		// v2.0: the Wails page shows the prompt (bridge_files.go).
		go ApproveHook()
		a.logf("连接请求：%s %s，等待接受", strings.ReplaceAll(whoText(req.Viewer, req.Remote), "\n", " · "), what)
		return
	}
	centerOnScreen(mw)
	setTopmost(mw.Handle(), true)
	mw.Show()
	win.SetForegroundWindow(mw.Handle())
	_ = accept.SetFocus()
	// Activation hands the focus to the first tab stop (the sound check
	// box, v1.19); put it back on 接受 once the window is up.
	mw.Synchronize(func() {
		if !done {
			_ = accept.SetFocus()
		}
	})
	a.logf("连接请求：%s %s，等待接受", strings.ReplaceAll(whoText(req.Viewer, req.Remote), "\n", " · "), what)
}

// hostPanel is the corner panel shown while a viewer is connected.
type hostPanel struct {
	mw       *walk.MainWindow
	who      *walk.Label
	dur      *walk.Label
	viewOnly *walk.CheckBox
	audio    *walk.CheckBox
	kick     *walk.PushButton
	since    time.Time
	stop     chan struct{}
	remote   string
	host     panelHost
	// agent: the session is hosted by the temporary service's agent and
	// reported over the pipe (agentpipe.go).
	agent bool
}

// panelHost is what the corner panel controls: the window's own host, or
// the temporary service's agent through its pipe.
type panelHost interface {
	ViewOnly() bool
	SetViewOnly(bool)
	AudioSupported() bool
	SessionAudio() bool
	SetSessionAudio(bool)
	Kick()
	PrivacyActive() (on, block bool)
}

// onViewer opens or closes the corner panel (UI thread).
func (a *App) onViewer(host *session.Host, v session.ViewerInfo, remote string, connected bool) {
	if a.host != host {
		return
	}
	if !connected {
		a.closeHostPanel()
		return
	}
	a.closeHostPanel()
	if a.panelOff() {
		return
	}
	p, err := a.newHostPanel(host, v, remote)
	if err != nil {
		a.logf("打开连接浮窗失败：%v", err)
		return
	}
	a.panel = p
}

// panelOff: [host] show_panel = false hides the corner panel.
func (a *App) panelOff() bool {
	if a.fileCfg != nil {
		if v, ok := a.fileCfg.boolean("host", "show_panel"); ok {
			return !v
		}
	}
	return false
}

func (a *App) closeHostPanel() {
	p := a.panel
	a.panel = nil
	if p == nil {
		return
	}
	close(p.stop)
	if !p.mw.IsDisposed() {
		p.mw.Close()
	}
	if Headless && PanelHook != nil {
		go PanelHook(false)
	}
}

func (a *App) newHostPanel(host panelHost, v session.ViewerInfo, remote string) (*hostPanel, error) {
	mw, err := walk.NewMainWindow()
	if err != nil {
		return nil, err
	}
	p := &hostPanel{mw: mw, since: time.Now(), stop: make(chan struct{}), remote: remote, host: host}
	_ = mw.SetTitle("远程协助 · 正在被连接")
	if icon, err := walk.NewIconFromResourceId(2); err == nil {
		_ = mw.SetIcon(icon)
	}
	mw.ToolBar().SetVisible(false)
	mw.StatusBar().SetVisible(false)
	_ = mw.SetSize(walk.Size{Width: 300, Height: 150})
	if a.bodyFont != nil {
		mw.SetFont(a.bodyFont)
	}
	layout := walk.NewVBoxLayout()
	_ = layout.SetMargins(walk.Margins{HNear: 12, VNear: 10, HFar: 12, VFar: 10})
	_ = layout.SetSpacing(6)
	_ = mw.SetLayout(layout)

	p.who, _ = walk.NewLabel(mw)
	p.who.SetText(strings.ReplaceAll(whoText(v, remote), "\n", " · "))
	_ = p.who.SetToolTipText(strings.ReplaceAll(whoText(v, remote), "\n", " · "))
	_ = p.who.SetEllipsisMode(walk.EllipsisEnd)
	p.dur, _ = walk.NewLabel(mw)
	p.dur.SetTextColor(colorIdle)
	_, _ = walk.NewVSpacer(mw)

	row, _ := walk.NewComposite(mw)
	rl := walk.NewHBoxLayout()
	_ = rl.SetMargins(walk.Margins{})
	_ = rl.SetSpacing(8)
	_ = row.SetLayout(rl)
	p.viewOnly, _ = walk.NewCheckBox(row)
	p.viewOnly.SetText("只看不控")
	p.viewOnly.SetToolTipText("勾选后对方只能看画面，键盘鼠标操作不生效；取消勾选恢复控制")
	p.viewOnly.SetChecked(host.ViewOnly() || !a.allowControl)
	p.viewOnly.SetEnabled(a.allowControl)
	if host.AudioSupported() {
		p.audio, _ = walk.NewCheckBox(row)
		p.audio.SetText("声音")
		p.audio.SetToolTipText("勾选时对方能听到本机正在播放的声音（对方也要开着声音）；取消勾选立即停止")
		p.audio.SetChecked(host.SessionAudio())
		p.audio.CheckedChanged().Attach(func() { host.SetSessionAudio(p.audio.Checked()) })
	}
	_, _ = walk.NewHSpacer(row)
	kick, _ := walk.NewPushButton(row)
	kick.SetText("断开")
	p.kick = kick
	_ = kick.SetMinMaxSize(walk.Size{Width: 72}, walk.Size{Width: 90})

	p.viewOnly.CheckedChanged().Attach(func() { host.SetViewOnly(p.viewOnly.Checked()) })
	kick.Clicked().Attach(func() {
		go host.Kick()
	})
	// Closing the panel only hides it; the connection stays.
	mw.Closing().Attach(func(canceled *bool, reason walk.CloseReason) {
		select {
		case <-p.stop:
		default:
			close(p.stop)
			if a.panel == p {
				a.panel = nil
			}
		}
	})

	p.tick()
	go func() {
		t := time.NewTicker(time.Second)
		defer t.Stop()
		for {
			select {
			case <-p.stop:
				return
			case <-t.C:
				mw.Synchronize(func() {
					select {
					case <-p.stop:
					default:
						p.tick()
					}
				})
			}
		}
	}()

	if a.theme.modern {
		applyFontTree(mw, a.bodyFont)
	}
	if Headless && PanelHook != nil {
		// v2.0: the Wails page shows the panel (bridge_files.go).
		go PanelHook(true)
		return p, nil
	}
	setToolWindow(mw.Handle())
	keepUnfocused(mw.Handle(), func(m string) { a.logf("%s", m) })
	stripTabStops(mw.Handle())
	placeBottomRight(mw)
	// Show without activating (walk shows with SW_SHOWNA): the user's
	// keystrokes keep going to whatever they had in front. v1.23 dropped
	// the SetForegroundWindow(prev) that followed (from a background
	// process it is refused and Windows flashes the other window instead),
	// WS_EX_NOACTIVATE (a click could not focus the panel, its close button
	// stayed dark) and topmost; keepUnfocused hands back any activation
	// that does not come from a click.
	mw.Show()
	placeBottomRight(mw)
	// v1.23: not topmost any more (user: it should not sit over every window);
	// it opens on top without taking focus and then behaves like a normal window.
	return p, nil
}

// sync puts the switches back to what the host reports (the agent's
// answer to a click, or a change on its side).
func (p *hostPanel) sync() {
	if p.host == nil {
		return
	}
	if p.viewOnly != nil && p.viewOnly.Enabled() && p.viewOnly.Checked() != p.host.ViewOnly() {
		p.viewOnly.SetChecked(p.host.ViewOnly())
	}
	if p.audio != nil && p.audio.Checked() != p.host.SessionAudio() {
		p.audio.SetChecked(p.host.SessionAudio())
	}
	p.tick()
}

func (p *hostPanel) tick() {
	d := time.Since(p.since).Round(time.Second)
	h, m, s := int(d.Hours()), int(d.Minutes())%60, int(d.Seconds())%60
	text := fmt.Sprintf("已连接 %02d:%02d", m, s)
	if h > 0 {
		text = fmt.Sprintf("已连接 %d:%02d:%02d", h, m, s)
	}
	// v1.21: the privacy screen indicator (the panel itself is under the
	// black window while it is on; this tells afterwards / in the log).
	if p.host != nil {
		if on, block := p.host.PrivacyActive(); on {
			text += " · 隐私屏已开启"
			if block {
				text += "（键鼠已屏蔽）"
			}
			p.dur.SetTextColor(colorErr)
		} else {
			p.dur.SetTextColor(colorIdle)
		}
	}
	p.dur.SetText(text)
}

func setTopmost(hwnd win.HWND, on bool) {
	after := win.HWND_TOPMOST
	if !on {
		after = win.HWND_NOTOPMOST
	}
	win.SetWindowPos(hwnd, after, 0, 0, 0, 0, win.SWP_NOMOVE|win.SWP_NOSIZE|win.SWP_NOACTIVATE)
}

// setToolWindow keeps the panel out of the taskbar and Alt+Tab and drops
// the minimise / maximise boxes.
func setToolWindow(hwnd win.HWND) {
	ex := win.GetWindowLong(hwnd, win.GWL_EXSTYLE)
	win.SetWindowLong(hwnd, win.GWL_EXSTYLE, (ex|win.WS_EX_TOOLWINDOW)&^win.WS_EX_NOACTIVATE)
	st := win.GetWindowLong(hwnd, win.GWL_STYLE)
	win.SetWindowLong(hwnd, win.GWL_STYLE, st&^(win.WS_MAXIMIZEBOX|win.WS_MINIMIZEBOX|win.WS_THICKFRAME))
	win.SetWindowPos(hwnd, 0, 0, 0, 0, 0, win.SWP_NOMOVE|win.SWP_NOSIZE|win.SWP_NOZORDER|win.SWP_FRAMECHANGED|win.SWP_NOACTIVATE)
}

// placeBottomRight moves a window to the bottom-right corner of the work
// area of the primary monitor, a little off the edges.
func placeBottomRight(w *walk.MainWindow) {
	hwnd := w.Handle()
	var r win.RECT
	if !win.GetWindowRect(hwnd, &r) {
		return
	}
	mon := win.MonitorFromWindow(hwnd, win.MONITOR_DEFAULTTOPRIMARY)
	var mi win.MONITORINFO
	mi.CbSize = uint32(unsafe.Sizeof(mi))
	if !win.GetMonitorInfo(mon, &mi) {
		return
	}
	wa := mi.RcWork
	ww, wh := r.Right-r.Left, r.Bottom-r.Top
	const gap = 12
	win.SetWindowPos(hwnd, 0, wa.Right-ww-gap, wa.Bottom-wh-gap, ww, wh, win.SWP_NOZORDER|win.SWP_NOACTIVATE)
}
