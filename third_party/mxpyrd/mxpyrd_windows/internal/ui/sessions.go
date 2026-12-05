//go:build windows

package ui

import (
	"context"
	"fmt"
	"net"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/lxn/walk"
	winapi "github.com/lxn/win"

	"mxpyrd/internal/platform"
	"mxpyrd/internal/platform/sound"
	"mxpyrd/internal/session"
	"mxpyrd/internal/transport"
)

// sessionManager owns the "远程会话" window and its tabs. Each tab is one
// independent viewer connection, so a controller can watch several hosts at
// the same time.
type sessionManager struct {
	app *App

	win      *walk.MainWindow
	tabs     *walk.TabWidget
	pages    []*remoteTab
	hook     *platform.KeyHook
	hookDone chan struct{}

	active atomic.Pointer[session.Client]

	// v2.0 test4 (bridge_remote.go): the Wails session window, the picture
	// area on it, and where a toolbar menu opens.
	host         winapi.HWND
	area         [4]int32
	menuX, menuY int32
}

func newSessionManager(app *App) *sessionManager {
	return &sessionManager{app: app, menuX: -1, menuY: -1}
}

// Frame-rate choices shown by the per-tab "帧率" button.
var fpsChoices = []int{15, 30, 60, 120}

// kbpsChoices are the bitrate caps offered in the toolbar (0 = automatic:
// resolution x quality preset, lowered by the network adaptation).
var kbpsChoices = []int{0, 2000, 4000, 6000, 8000, 10000, 15000, 20000, 30000, 50000}

func kbpsLabel(k int) string {
	if k <= 0 {
		return "自动"
	}
	return fmt.Sprintf("%d Mbps", k/1000)
}

// defaultMaxKbps reads [client] max_mbps (0 or empty = automatic).
func (m *sessionManager) defaultMaxKbps() int {
	if m.app.fileCfg == nil {
		return 0
	}
	v, ok := m.app.fileCfg.str("client", "max_mbps")
	if !ok {
		return 0
	}
	f, err := strconv.ParseFloat(strings.TrimSpace(v), 64)
	if err != nil || f <= 0 {
		return 0
	}
	if f > 65 {
		f = 65
	}
	return int(f * 1000)
}

// Resolution choices; width -1 means "use the quality preset".
var resolutionChoices = []struct {
	label string
	width int
}{
	{"自动", -1},
	{"原始", 0},
	{"2K", 2560},
	{"1080p", 1920},
	{"720p", 1280},
}

// open creates the session window if needed and starts connecting in a tab.
// Disconnected tabs are reused so tab pages are never destroyed (walk's tab
// page disposal can panic when a layout is still pending).
func (m *sessionManager) open(target dialTarget, password string) {
	addr := target.label
	if err := m.ensureWindow(); err != nil {
		m.app.logf("打开会话窗口失败: %v", err)
		return
	}

	var tab *remoteTab
	for i, t := range m.pages {
		if t.client.Load() == nil && !t.dialing.Load() && !t.closed.Load() {
			tab = t
			_ = m.tabs.SetCurrentIndex(i)
			break
		}
	}
	if tab == nil {
		tab = m.newTab(addr)
		m.pages = append(m.pages, tab)
		if err := m.tabs.Pages().Add(tab.page); err != nil {
			m.app.logf("创建标签页失败: %v", err)
			return
		}
		_ = m.tabs.SetCurrentIndex(len(m.pages) - 1)
	} else {
		tab.reuse(addr)
	}
	if m.win != nil {
		m.win.RequestLayout()
	}
	tab.dialing.Store(true)
	tab.cancelDial.Store(false)
	gen := tab.gen.Add(1)
	m.refreshActive()
	tab.setStatus("正在连接 "+addr, colorIdle)

	go m.dial(tab, target, password, gen)
}

func (m *sessionManager) ensureWindow() error {
	if m.win != nil {
		if remoteMode() {
			go RemoteOpenHook()
		} else {
			winapi.ShowWindow(m.win.Handle(), winapi.SW_RESTORE)
			_ = m.win.BringToTop()
		}
		if m.hook == nil {
			m.installHook()
		}
		return nil
	}

	win, err := walk.NewMainWindow()
	if err != nil {
		return err
	}
	win.SetTitle("远程会话")
	if icon, ierr := walk.NewIconFromResourceId(2); ierr == nil {
		_ = win.SetIcon(icon)
	}
	_ = win.SetSize(walk.Size{Width: 1100, Height: 760})

	if m.app.theme.modern {
		if m.app.windowBrush != nil {
			win.SetBackground(m.app.windowBrush)
		}
		if m.app.bodyFont != nil {
			win.SetFont(m.app.bodyFont)
		}
	}

	layout := walk.NewVBoxLayout()
	margin := 10
	if m.app.theme.modern {
		margin = 12
	}
	_ = layout.SetMargins(walk.Margins{HNear: margin, VNear: margin, HFar: margin, VFar: margin})
	_ = layout.SetSpacing(6)
	if err := win.SetLayout(layout); err != nil {
		win.Dispose()
		return err
	}

	tabs, err := walk.NewTabWidget(win)
	if err != nil {
		win.Dispose()
		return err
	}
	_ = layout.SetStretchFactor(tabs, 1)
	tabs.CurrentIndexChanged().Attach(func() {
		m.refreshActive()
		if idx := tabs.CurrentIndex(); idx >= 0 && idx < len(m.pages) && m.pages[idx].screen != nil {
			m.pages[idx].screen.Invalidate()
		}
	})

	m.win = win
	m.tabs = tabs

	win.Closing().Attach(func(canceled *bool, reason walk.CloseReason) {
		// Cancel walk's own close (disposing a secondary MainWindow ends the
		// whole application) and destroy the native window ourselves after
		// disconnecting the sessions.
		*canceled = true
		m.app.logf("会话窗口关闭：断开所有会话并关闭窗口")
		m.ui(func() { m.closeWindow() })
	})

	if remoteMode() {
		go RemoteOpenHook()
	} else {
		centerOnScreen(win)
		win.Show()
		_ = win.BringToTop()
	}
	m.installHook()
	return nil
}

// hookTarget is the window that must be in front for keys to go to the
// remote computer.
func (m *sessionManager) hookTarget() winapi.HWND {
	if remoteMode() && m.host != 0 {
		return m.host
	}
	return m.win.Handle()
}

func (m *sessionManager) installHook() {
	if m.hook != nil && m.win != nil {
		m.hook.SetTarget(m.hookTarget())
		return
	}
	hook, err := platform.StartKeyHook(m.hookTarget(), func(ev platform.KeyEvent) {
		if client := m.active.Load(); client != nil {
			client.SendKey(session.KeyEvent{
				Down:     ev.Down,
				Extended: ev.Extended,
				VK:       ev.VK,
				Scan:     ev.Scan,
			})
		}
	})
	if err != nil {
		m.app.logf("键盘钩子安装失败（键盘将无法控制对方）: %v", err)
		return
	}
	m.hook = hook
	m.refreshActive()
	m.hookDone = make(chan struct{})
	m.app.logf("键盘钩子已安装：钩子线程 %d", hook.ThreadID())
	done := m.hookDone
	go func() {
		select {
		case <-hook.EscapeC():
			m.ui(func() { m.closeActiveTab() })
		case <-done:
		}
	}()
}

// disconnectAll drops every client connection but keeps the tab pages and the
// window alive. Pages are reused by the next connection.
func (m *sessionManager) disconnectAll() {
	for _, tab := range m.pages {
		tab.disconnect()
	}
	m.active.Store(nil)
	m.updateClientStatus()
}

// closeWindow disconnects everything and destroys the session window. A new
// one is created by the next connection.
func (m *sessionManager) closeWindow() {
	m.disconnectAll()
	if m.hook != nil {
		m.hook.SetTarget(0)
	}
	if remoteMode() {
		for _, t := range m.pages {
			m.disposeScreen(t)
		}
		defer func() { go RemoteCloseHook() }()
	}
	hwnd := uintptr(0)
	if m.win != nil {
		hwnd = uintptr(m.win.Handle())
	}
	m.win = nil
	m.tabs = nil
	m.pages = nil
	if hwnd != 0 {
		winapi.DestroyWindow(winapi.HWND(hwnd))
	}
}

// destroyPage frees a tab page that was taken off the tab strip. Disposal
// runs on a later turn of the message loop, after the layout the removal
// queued, because walk can panic disposing a page with a layout pending.
func (m *sessionManager) destroyPage(t *remoteTab) {
	if t.screen != nil {
		t.screen.releaseBack()
	}
	page := t.page
	if page == nil {
		return
	}
	time.AfterFunc(300*time.Millisecond, func() {
		m.ui(func() {
			defer func() {
				if r := recover(); r != nil {
					m.app.logf("释放标签页出错（已忽略）：%v", r)
				}
			}()
			m.disposeScreen(t)
			if !page.IsDisposed() {
				page.Dispose()
			}
		})
	})
}

// closeTab ends a tab's session and takes the tab off the strip; the last
// tab closes the whole session window. msg, when set, is shown in the main
// window (why the session ended). Runs on the UI thread, deferred so it is
// never inside a handler of a control on the page being removed.
func (m *sessionManager) closeTab(t *remoteTab, msg string, color walk.Color) {
	m.ui(func() {
		idx := -1
		for i, p := range m.pages {
			if p == t {
				idx = i
				break
			}
		}
		if idx < 0 {
			return
		}
		t.disconnect()
		if len(m.pages) == 1 {
			m.closeWindow()
		} else {
			// walk lays out a tab widget from a snapshot of its pages and
			// current index; RemoveAt shrinks the list before it fixes the
			// index, and the layout it triggers in between indexes past the
			// end and panics. Suspend layout until the removal is complete.
			if m.win != nil {
				m.win.SetSuspended(true)
			}
			if m.tabs != nil {
				m.tabs.SetSuspended(true)
				_ = m.tabs.Pages().RemoveAt(idx)
				m.tabs.SetSuspended(false)
			}
			if m.win != nil {
				m.win.SetSuspended(false)
			}
			m.pages = append(m.pages[:idx], m.pages[idx+1:]...)
			m.destroyPage(t)
			if m.tabs != nil {
				next := idx
				if next >= len(m.pages) {
					next = len(m.pages) - 1
				}
				_ = m.tabs.SetCurrentIndex(next)
			}
			if m.win != nil {
				m.win.RequestLayout()
			}
			m.refreshActive()
			m.updateClientStatus()
		}
		if msg != "" {
			m.app.reportClient(msg, color)
		}
	})
}

func (m *sessionManager) liveCount() int {
	n := 0
	for _, tab := range m.pages {
		if tab.getClient() != nil {
			n++
		}
	}
	return n
}

// closeAll disconnects every session; used when the application exits.
func (m *sessionManager) closeAll() {
	m.disconnectAll()
}

// updateClientStatus keeps the main window's status in sync with the number
// of live sessions.
func (m *sessionManager) updateClientStatus() {
	m.app.updateClientStatus()
}

func (m *sessionManager) ui(f func()) {
	if m.app != nil && m.app.mw != nil {
		m.app.mw.Synchronize(f)
	}
}

func (m *sessionManager) newTab(addr string) *remoteTab {
	tab := &remoteTab{
		mgr:          m,
		addr:         addr,
		monitorIndex: -1,
	}

	page, err := walk.NewTabPage()
	if err != nil {
		return tab
	}
	page.SetTitle(addr)
	layout := walk.NewVBoxLayout()
	_ = layout.SetMargins(walk.Margins{HNear: 6, VNear: 6, HFar: 6, VFar: 6})
	_ = layout.SetSpacing(6)
	_ = page.SetLayout(layout)
	tab.page = page

	toolbar, err := walk.NewComposite(page)
	if err != nil {
		return tab
	}
	toolbarLayout := walk.NewHBoxLayout()
	_ = toolbarLayout.SetMargins(walk.Margins{})
	_ = toolbarLayout.SetSpacing(6)
	if err := toolbar.SetLayout(toolbarLayout); err != nil {
		return tab
	}
	if m.app.theme.modern && m.app.windowBrush != nil {
		toolbar.SetBackground(m.app.windowBrush)
	}

	tab.disconnectBtn, _ = walk.NewPushButton(toolbar)
	tab.disconnectBtn.SetText("断开")
	tab.disconnectBtn.Clicked().Attach(func() { m.closeTab(tab, "", colorIdle) })

	// v1.30: the picture settings live in one 「画面 ▼」 menu; their old
	// buttons stay (hidden) as the place each setting's menu is built.
	tab.viewBtn, _ = walk.NewPushButton(toolbar)
	tab.viewBtn.SetText("画面 ▼")
	tab.viewBtn.SetToolTipText("画质、分辨率、帧率、码率、真彩、切换屏幕")
	tab.viewBtn.Clicked().Attach(func() { tab.showViewMenu() })

	qualityNames := []string{"流畅", "均衡", "清晰"}
	tab.qualityBtn, _ = walk.NewPushButton(toolbar)
	tab.qualityBtn.SetVisible(false)
	tab.quality = 2
	tab.updateQualityText()
	tab.onQuality = attachClick(tab.qualityBtn, func() {
		idx := tab.mgr.showMenu(tab.menuAnchor(tab.qualityBtn), qualityNames, tab.quality)
		if idx < 0 {
			return
		}
		tab.quality = idx
		tab.updateQualityText()
		tab.sendStream()
	})

	resNames := make([]string, len(resolutionChoices))
	for i, opt := range resolutionChoices {
		resNames[i] = opt.label
	}
	tab.resBtn, _ = walk.NewPushButton(toolbar)
	tab.resBtn.SetVisible(false)
	tab.resIndex = 1
	tab.updateResText()
	tab.onRes = attachClick(tab.resBtn, func() {
		idx := tab.mgr.showMenu(tab.menuAnchor(tab.resBtn), resNames, tab.resIndex)
		if idx < 0 {
			return
		}
		tab.resIndex = idx
		tab.updateResText()
		tab.sendStream()
	})

	fpsNames := make([]string, len(fpsChoices))
	for i, v := range fpsChoices {
		fpsNames[i] = fmt.Sprintf("%d", v)
	}
	tab.fpsBtn, _ = walk.NewPushButton(toolbar)
	tab.fpsBtn.SetVisible(false)
	tab.fps = 60
	tab.updateFPSText()
	tab.onFPS = attachClick(tab.fpsBtn, func() {
		idx := tab.mgr.showMenu(tab.menuAnchor(tab.fpsBtn), fpsNames, tab.fps)
		if idx < 0 || idx >= len(fpsChoices) {
			return
		}
		tab.fps = fpsChoices[idx]
		tab.updateFPSText()
		tab.sendStream()
	})

	kbpsNames := make([]string, len(kbpsChoices))
	for i, v := range kbpsChoices {
		kbpsNames[i] = kbpsLabel(v)
	}
	tab.kbpsBtn, _ = walk.NewPushButton(toolbar)
	tab.kbpsBtn.SetVisible(false)
	tab.kbpsBtn.SetToolTipText("码率上限：自动 = 按分辨率和画质自动定，网络差时自动往下调；选一个值则不超过它（网络差时仍会往下调）。选择会记住，作为以后连接的默认值")
	tab.maxKbps = m.defaultMaxKbps()
	tab.updateKbpsText()
	tab.onKbps = attachClick(tab.kbpsBtn, func() {
		cur := -1
		for i, v := range kbpsChoices {
			if v == tab.maxKbps {
				cur = i
			}
		}
		idx := tab.mgr.showMenu(tab.menuAnchor(tab.kbpsBtn), kbpsNames, cur)
		if idx < 0 || idx >= len(kbpsChoices) {
			return
		}
		tab.maxKbps = kbpsChoices[idx]
		tab.updateKbpsText()
		tab.sendStream()
		if m.app.fileCfg != nil {
			_ = m.app.fileCfg.set("client", "max_mbps", strconv.Itoa(tab.maxKbps/1000))
		}
		m.app.logf("码率上限：%s", kbpsLabel(tab.maxKbps))
	})

	// v1.19 remote sound: on / off for this tab, takes effect at once.
	tab.audioBtn, _ = walk.NewPushButton(toolbar)
	tab.audioOn = m.app.clientAudio
	tab.updateAudioText()
	if sound.Backend() == nil {
		tab.audioBtn.SetEnabled(false)
		tab.audioBtn.SetToolTipText("这个版本没有声音支持")
	} else {
		tab.audioBtn.SetToolTipText("播放 / 关闭对方电脑的声音（对方需 v1.19 起）。默认值在设置「连接时播放对方声音」")
	}
	tab.audioBtn.Clicked().Attach(func() {
		tab.audioOn = !tab.audioOn
		tab.updateAudioText()
		if client := tab.getClient(); client != nil {
			client.SetAudioEnabled(tab.audioOn)
		}
		if tab.audioOn {
			m.app.logf("声音：开")
		} else {
			m.app.logf("声音：关")
		}
	})

	// v1.25 recording: start / stop for this tab.
	tab.recBtn, _ = walk.NewPushButton(toolbar)
	tab.updateRecText()
	tab.recBtn.SetToolTipText("录屏：把收到的画面原样存成 MP4（不重新编码，几乎不占 CPU），默认存在程序目录的 mxpy_rd_recordvideo。只能录 H.264 / H.265 / AV1 画面；声音需要正在播放对方声音。设置里可选连接后自动录屏")
	tab.recBtn.Clicked().Attach(func() {
		if tab.rec != nil {
			tab.stopRecord()
		} else {
			tab.startRecord(true)
		}
	})

	// v1.25 true colour (4:4:4): on / off for this tab, remembered.
	tab.colorBtn, _ = walk.NewPushButton(toolbar)
	tab.colorBtn.SetVisible(false)
	tab.trueColor = m.app.trueColor
	tab.updateColorText()
	tab.colorBtn.SetToolTipText("真彩：画面色度不压缩（4:4:4），彩色小字更清楚，码率约高五成到一倍。对方需 v1.25 起，且对方显卡（NVIDIA）或 H.264 软件编码支持；不支持时自动用普通模式")
	tab.onColor = attachClick(tab.colorBtn, func() {
		tab.trueColor = !tab.trueColor
		tab.updateColorText()
		m.app.trueColor = tab.trueColor
		if m.app.fileCfg != nil {
			_ = m.app.fileCfg.set("client", "true_color", strconv.FormatBool(tab.trueColor))
		}
		if client := tab.getClient(); client != nil {
			client.SetTrueColor(tab.trueColor)
		}
		if tab.trueColor {
			m.app.logf("真彩：开")
		} else {
			m.app.logf("真彩：关")
		}
	})

	tab.monitorBtn, _ = walk.NewPushButton(toolbar)
	tab.monitorBtn.SetText("屏幕：全部")
	tab.monitorBtn.SetEnabled(false)
	tab.monitorBtn.SetVisible(false)
	tab.monitorBtn.Clicked().Attach(func() { tab.cycleMonitor() })

	// v1.30: Ctrl+Alt+Del and lock live in one 「操作 ▼」 menu (hidden for a
	// phone, which gets back / home / recents instead).
	tab.opsBtn, _ = walk.NewPushButton(toolbar)
	tab.opsBtn.SetText("操作 ▼")
	tab.opsBtn.SetToolTipText("发送 Ctrl+Alt+Del、锁定对方电脑")
	tab.opsBtn.Clicked().Attach(func() { tab.showOpsMenu() })

	// Ctrl+Alt+Del cannot travel as ordinary keystrokes (Windows handles it in
	// the kernel); the host's system service generates it on request.
	tab.sasBtn, _ = walk.NewPushButton(toolbar)
	tab.sasBtn.SetText("Ctrl+Alt+Del")
	tab.sasBtn.SetVisible(false)
	tab.sasBtn.SetToolTipText("发送 Ctrl+Alt+Del（需要对方以系统服务或临时系统服务方式运行）")
	tab.onSAS = attachClick(tab.sasBtn, func() {
		if client := tab.getClient(); client != nil {
			client.SendSAS()
			m.app.logf("已请求对方 Ctrl+Alt+Del")
		}
	})

	// v1.21 remote lock and privacy screen; hidden until the host
	// announces them.
	tab.lockBtn, _ = walk.NewPushButton(toolbar)
	tab.lockBtn.SetText("锁屏")
	tab.lockBtn.SetToolTipText("锁定对方电脑（相当于对方按 Win+L）。需要对方 v1.21 起并允许你控制")
	tab.lockBtn.SetVisible(false)
	tab.onLock = attachClick(tab.lockBtn, func() {
		if client := tab.getClient(); client != nil {
			go client.LockScreen()
			m.app.logf("已请求对方锁屏")
		}
	})
	m.newPrivacyButton(tab, toolbar)

	// v1.30 phone hosts: Android's back / home / recents, sent as the
	// Esc / Home / Win keys the phone maps to them. Shown only when the host
	// says it is a phone (FeatureMobile).
	tab.backBtn = newNavButton(toolbar, "返回", "手机的返回键（也可以按 Esc 或点鼠标右键）", func() { tab.sendNavKey(0x1B, false) })
	tab.homeBtn = newNavButton(toolbar, "主页", "回到手机桌面（也可以按 Home 键或点鼠标中键）", func() { tab.sendNavKey(0x24, true) })
	tab.recentBtn = newNavButton(toolbar, "最近任务", "打开手机的最近任务（也可以按 Win 键）", func() { tab.sendNavKey(0x5B, true) })

	tab.fullBtn, _ = walk.NewPushButton(toolbar)
	tab.fullBtn.SetText("全屏")
	tab.fullBtn.Clicked().Attach(func() { m.toggleFullscreen() })

	toolbarLayout.SetStretchFactor(tab.disconnectBtn, 0)

	tab.screen, _ = newScreenView(page)
	tab.screen.SetInvalidatesOnResize(true)
	tab.screen.onLog = func(s string) { m.app.logf("%s", s) }
	if m.app.hwDecode && tab.screen != nil {
		// v1.28: draw this tab's picture with the graphics card.
		if p, err := platform.NewGPUPresenter(tab.screen.Handle()); err == nil {
			tab.screen.gpu = p
		} else {
			m.app.logf("显卡绘制不可用（%v），画面用 CPU 绘制", err)
		}
	}
	tab.screen.onSize = func(w, h int) {
		m.ui(func() { m.app.logf("画面尺寸：%dx%d", w, h) })
	}
	tab.screen.onMove = func(nx, ny int) {
		if client := tab.getClient(); client != nil {
			client.SendMouseMove(nx, ny)
		}
	}
	tab.screen.onButton = func(button int, down bool, nx, ny int) {
		if client := tab.getClient(); client != nil {
			client.SendMouseButton(button, down, nx, ny)
		}
	}
	tab.screen.onWheel = func(delta int) {
		if client := tab.getClient(); client != nil {
			client.SendWheel(delta)
		}
	}
	tab.screen.setStatus("正在连接…")

	statusPanel, err := walk.NewComposite(page)
	if err != nil {
		return tab
	}
	if m.app.theme.modern && m.app.windowBrush != nil {
		statusPanel.SetBackground(m.app.windowBrush)
	}
	statusLayout := walk.NewHBoxLayout()
	_ = statusLayout.SetMargins(walk.Margins{HNear: 4, VNear: 2, HFar: 4, VFar: 2})
	_ = statusLayout.SetSpacing(4)
	_ = statusPanel.SetLayout(statusLayout)
	// One status line high. The badge's text area can grow, and walk then
	// lets the panel grow past the badge's own height (v1.17.3 filled half
	// the window), so the panel is pinned too.
	_ = statusPanel.SetMinMaxSize(walk.Size{Height: 30}, walk.Size{Height: 30})
	tab.status, _ = m.app.newStatus(statusPanel, "正在连接 "+addr, colorIdle)
	_ = statusLayout.SetStretchFactor(tab.status, 1)

	_ = layout.SetStretchFactor(toolbar, 0)
	// The status badge counts as growable to walk, and walk hands the first
	// growable item only its share of the spare height; a large factor gives
	// the picture all of it (v1.17.5).
	_ = layout.SetStretchFactor(tab.screen, 1000)
	_ = layout.SetStretchFactor(statusPanel, 0)

	if remoteMode() {
		m.adopt(tab)
	}
	return tab
}

func (m *sessionManager) dial(tab *remoteTab, target dialTarget, password string, gen int32) {
	clipEnabled := m.app.clientClip
	var raw net.Conn
	if target.public != nil {
		ctx, cancel := context.WithCancel(context.Background())
		tab.setDialCancel(cancel)
		pcfg := *target.public
		pcfg.OnStage = func(text string) {
			if tab.closed.Load() || tab.gen.Load() != gen {
				return
			}
			tab.screen.setStatus(text)
			m.ui(func() {
				if tab.gen.Load() == gen && !tab.closed.Load() {
					tab.setStatus(text+" · "+tab.addr, colorIdle)
				}
			})
		}
		conn, err := transport.Dial(ctx, pcfg, m.app.logf)
		tab.setDialCancel(nil)
		cancel()
		if err != nil {
			m.ui(func() { tab.onDialError(err, gen) })
			return
		}
		if tab.gen.Load() != gen || tab.closed.Load() {
			_ = conn.Close()
			return
		}
		raw = conn
		noteRoute(target.peer, conn.Path())
		label := target.label + "（" + pathLabel(conn.Path()) + "）"
		m.ui(func() {
			if tab.gen.Load() == gen {
				tab.addr = label
			}
		})
	}
	opts := session.ClientOptions{
		OnFrame: func(b *session.Bitmap, dirty []session.DirtyRect) {
			if tab.closed.Load() || tab.gen.Load() != gen {
				return
			}
			tab.screen.setFrame(b, dirty)
		},
		OnScreenInfo: func(info session.ScreenInfo) {
			m.ui(func() {
				if !tab.closed.Load() && tab.gen.Load() == gen {
					tab.setMonitors(info)
				}
			})
		},
		OnCursor: func(c session.CursorEvent) {
			m.ui(func() {
				if !tab.closed.Load() && tab.gen.Load() == gen {
					tab.screen.setCursor(c)
				}
			})
		},
		OnClose: func(err error) {
			m.ui(func() { tab.onClosed(err, gen) })
		},
		Logf:             m.app.logf,
		Clipboard:        m.app.clipboard,
		ClipboardEnabled: clipEnabled,
		Video:            platform.SystemVideoCodecs().WithPresenter(tab.screen.gpu),
		ScreenSize:       platform.PrimaryScreenMode,
		Codec:            m.app.codecPref("client"),
		NoUDP:            !m.app.udpEnabled("client"),
		Audio:            sound.Backend(),
		AudioEnabled:     tab.audioOn,
		TrueColor:        tab.trueColor,
		Viewer:           m.app.viewerInfo(),
		OnWaitApproval: func() {
			m.ui(func() {
				if !tab.closed.Load() && tab.gen.Load() == gen {
					tab.setStatus("密码正确，等待对方点击接受（最多 30 秒）… · "+tab.addr, colorIdle)
					tab.screen.setStatus("等待对方点击接受…")
					m.app.setClientStatus("等待对方点击接受（最多 30 秒）…", colorIdle)
				}
			})
		},
	}
	var client *session.Client
	var err error
	if raw != nil {
		client, err = session.DialConn(raw, password, opts)
	} else {
		client, err = session.Dial(target.label, password, opts)
	}
	if err != nil {
		m.ui(func() { tab.onDialError(err, gen) })
		return
	}
	m.ui(func() {
		tab.attach(client, gen)
		if tab.getClient() == client {
			tab.livePeer = target.peer
			m.app.noteConnected(target, password)
		}
	})
}

func (m *sessionManager) refreshActive() {
	idx := -1
	if m.tabs != nil {
		idx = m.tabs.CurrentIndex()
	}
	var client *session.Client
	var area winapi.HWND
	if idx >= 0 && idx < len(m.pages) {
		client = m.pages[idx].getClient()
		if client != nil && m.pages[idx].screen != nil {
			area = m.pages[idx].screen.Handle()
		}
	}
	m.active.Store(client)
	if m.hook != nil {
		m.hook.SetArea(area)
	}
	m.placeScreens()
}

func (m *sessionManager) closeActiveTab() {
	if m.tabs == nil {
		return
	}
	idx := m.tabs.CurrentIndex()
	if idx >= 0 && idx < len(m.pages) {
		m.closeTab(m.pages[idx], "", colorIdle)
	}
}

// showMenu opens the native dropdown menu for a toolbar button. The keyboard
// hook is suspended while the menu is open so arrow keys / Esc reach the menu
// instead of being forwarded to the remote computer.
func (m *sessionManager) showMenu(anchor *walk.PushButton, items []string, checked int) int {
	if m.win == nil || anchor == nil {
		return -1
	}
	if remoteMode() && m.host != 0 {
		return m.showMenuAt(items, checked)
	}
	if m.hook != nil {
		m.hook.SetSuspended(true)
		defer m.hook.SetSuspended(false)
	}
	return platform.ShowPopupMenu(m.win.Handle(), anchor.Handle(), items, checked)
}

func (m *sessionManager) setClipboardEnabled(enabled bool) {
	for _, tab := range m.pages {
		if client := tab.getClient(); client != nil {
			client.SetClipboardEnabled(enabled)
		}
	}
}

func (m *sessionManager) toggleFullscreen() {
	if m.win == nil {
		return
	}
	if remoteMode() {
		if RemoteFullscreenHook != nil {
			go RemoteFullscreenHook()
		}
		return
	}
	_ = m.win.SetFullscreen(!m.win.Fullscreen())
}

// remoteTab is one tab/page with its own client and screen widget.
type remoteTab struct {
	adopted bool // v2.0: the picture is a top-level window over the Wails page
	mgr     *sessionManager
	page    *walk.TabPage
	addr    string

	client     atomic.Pointer[session.Client]
	closed     atomic.Bool
	dialing    atomic.Bool
	cancelDial atomic.Bool
	gen        atomic.Int32

	dialMu     sync.Mutex
	dialCancel context.CancelFunc

	screen        *screenView
	status        statusLabel
	monitorBtn    *walk.PushButton
	fullBtn       *walk.PushButton
	sasBtn        *walk.PushButton
	disconnectBtn *walk.PushButton
	qualityBtn    *walk.PushButton
	resBtn        *walk.PushButton
	fpsBtn        *walk.PushButton
	kbpsBtn       *walk.PushButton
	audioBtn      *walk.PushButton
	colorBtn      *walk.PushButton
	recBtn        *walk.PushButton
	rec           *sessionRecorder // UI thread only
	trueColor     bool
	privacyBtn    *walk.PushButton
	viewBtn       *walk.PushButton // v1.30 「画面 ▼」
	opsBtn        *walk.PushButton // v1.30 「操作 ▼」
	backBtn       *walk.PushButton // v1.30 phone: back
	homeBtn       *walk.PushButton // v1.30 phone: home
	recentBtn     *walk.PushButton // v1.30 phone: recents
	lockAvail     bool             // host offers 锁屏 (FeatureLock)
	isMobile      bool             // host is a phone (FeatureMobile)

	onQuality, onRes, onFPS, onKbps, onColor, onSAS, onLock func()
	lockBtn                                                 *walk.PushButton
	audioOn                                                 bool
	// What the status line shows, for the Wails page.
	statusText  string
	statusColor walk.Color
	statusTip   string
	// livePeer is the recent-list key of the connected peer, "" when not
	// connected (v1.20: 「连接中」 in the list, last time updated on
	// disconnect).
	livePeer string

	monitors     []session.Monitor
	monitorIndex int
	quality      int
	fps          int
	resIndex     int
	maxKbps      int

	statsStop chan struct{}
}

func (t *remoteTab) getClient() *session.Client {
	return t.client.Load()
}

func (t *remoteTab) setStatus(text string, color walk.Color) {
	t.statusText, t.statusColor = text, color
	if t.status == nil {
		return
	}
	t.status.SetText(text)
	t.status.SetTextColor(color)
}

func (t *remoteTab) setMonitors(info session.ScreenInfo) {
	t.monitors = info.Monitors
	for i, m := range info.Monitors {
		primary := ""
		if m.Primary {
			primary = "（主屏）"
		}
		t.mgr.app.logf("对方显示器 %d：%dx%d @ %d,%d%s", i+1, m.Width, m.Height, m.X, m.Y, primary)
	}
	if t.monitorBtn != nil {
		if len(info.Monitors) > 1 {
			t.monitorBtn.SetEnabled(true)
		} else {
			t.monitorBtn.SetEnabled(false)
		}
		t.updateMonitorLabel()
	}
}

func (t *remoteTab) updateMonitorLabel() {
	if t.monitorBtn == nil {
		return
	}
	if len(t.monitors) <= 1 {
		t.monitorBtn.SetText("屏幕：单屏")
		return
	}
	if t.monitorIndex < 0 {
		t.monitorBtn.SetText(fmt.Sprintf("屏幕：全部(%d)", len(t.monitors)))
	} else {
		t.monitorBtn.SetText(fmt.Sprintf("屏幕：%d/%d", t.monitorIndex+1, len(t.monitors)))
	}
}

func (t *remoteTab) cycleMonitor() {
	if len(t.monitors) <= 1 {
		return
	}
	t.monitorIndex++
	if t.monitorIndex >= len(t.monitors) {
		t.monitorIndex = -1
	}
	t.updateMonitorLabel()
	t.screen.clear("正在切换屏幕…")
	if client := t.getClient(); client != nil {
		go func() {
			client.SendMonitor(t.monitorIndex)
			client.RequestKey()
		}()
	}
	if t.monitorIndex < 0 {
		t.mgr.app.logf("切换屏幕：全部")
	} else {
		t.mgr.app.logf("切换屏幕：第 %d 块", t.monitorIndex+1)
	}
}

func (t *remoteTab) updateQualityText() {
	if t.qualityBtn == nil {
		return
	}
	names := []string{"流畅", "均衡", "清晰"}
	if t.quality >= 0 && t.quality < len(names) {
		t.qualityBtn.SetText("画质：" + names[t.quality] + " ▼")
	}
}

func (t *remoteTab) updateResText() {
	if t.resBtn == nil || t.resIndex < 0 || t.resIndex >= len(resolutionChoices) {
		return
	}
	t.resBtn.SetText("分辨率：" + resolutionChoices[t.resIndex].label + " ▼")
}

func (t *remoteTab) updateFPSText() {
	if t.fpsBtn == nil {
		return
	}
	t.fpsBtn.SetText(fmt.Sprintf("帧率：%d ▼", t.fps))
}

func (t *remoteTab) streamSettings() session.StreamSettings {
	s := session.PresetSettings(t.quality)
	if t.resIndex > 0 {
		s.MaxWidth = resolutionChoices[t.resIndex].width
	}
	s.FPS = t.fps
	s.MaxKbps = t.maxKbps
	return s
}

func (t *remoteTab) updateKbpsText() {
	if t.kbpsBtn == nil {
		return
	}
	t.kbpsBtn.SetText("码率：" + kbpsLabel(t.maxKbps) + " ▼")
}

func (t *remoteTab) updateColorText() {
	if t.colorBtn == nil {
		return
	}
	if t.trueColor {
		t.colorBtn.SetText("真彩：开")
	} else {
		t.colorBtn.SetText("真彩：关")
	}
}

func (t *remoteTab) updateAudioText() {
	if t.audioBtn == nil {
		return
	}
	if t.audioOn {
		t.audioBtn.SetText("声音：开")
	} else {
		t.audioBtn.SetText("声音：关")
	}
}

// audioNote is the sound part of the status line (empty when nothing is
// worth a word there) and of its tooltip.
func audioNote(a session.AudioStatus) (line, tip string) {
	if !a.Supported {
		return "", ""
	}
	if !a.Enabled {
		return "", "声音：已关闭（工具栏「声音」打开）"
	}
	if !a.Answered {
		return "", "声音：对方版本不支持（需 v1.19 起）"
	}
	switch a.State {
	case session.AudioNoDevice:
		return "对方没有声音设备", "声音：对方没有播放设备，或 Windows Audio 服务未运行"
	case session.AudioDenied:
		return "", "声音：对方未允许传送声音"
	case session.AudioUnsupported:
		return "", "声音：对方的版本不支持"
	case session.AudioOn:
		if !a.LocalDevice {
			return "本机没有声音设备", "声音：本机没有可用的播放设备"
		}
		path := "原连接"
		if a.UDP {
			path = "UDP"
		}
		p := a.Player
		return "", fmt.Sprintf("声音：Opus %d kbps · %s · 缓冲 %d ms · 抖动 %.0f ms · 纠错补回 %d · 丢失 %d",
			a.Kbps, path, p.BufferMs, p.JitterMs, p.FEC, p.Lost)
	}
	return "", "声音：正在打开对方的声音设备…"
}

func (t *remoteTab) sendStream() {
	client := t.getClient()
	if client == nil {
		return
	}
	s := t.streamSettings()
	go client.SendStreamSettings(s)
}

func (t *remoteTab) attach(client *session.Client, gen int32) {
	if t.closed.Load() || t.cancelDial.Load() || t.gen.Load() != gen {
		go client.Close()
		return
	}
	t.dialing.Store(false)
	t.client.Store(client)
	client.Start()
	if t.mgr.app.recAuto {
		t.startRecord(false)
	} else if t.rec != nil {
		// Reconnected while recording: carry on into a new file.
		client.SetRecorder(t.rec)
	}
	settings := t.streamSettings()
	monitor := t.monitorIndex
	go func() {
		client.SendStreamSettings(settings)
		client.SendMonitor(monitor)
	}()

	t.page.SetTitle(t.addr)
	t.setStatus("已连接 "+t.addr, colorOK)
	t.screen.setStatus("正在接收画面…")
	t.screen.Invalidate()
	t.startStats(client)
	t.mgr.refreshActive()
	t.mgr.updateClientStatus()
	t.mgr.app.logf("已连接到 %s", t.addr)

	// The first full frame may arrive before the tab has been laid out; force
	// one more repaint shortly afterwards so the whole desktop is visible
	// without having to touch a control. A delayed keyframe request makes sure
	// there is a complete frame even if the initial one was missed.
	time.AfterFunc(300*time.Millisecond, func() {
		t.mgr.ui(func() {
			if !t.closed.Load() && t.getClient() == client {
				t.screen.Invalidate()
			}
		})
	})
	time.AfterFunc(800*time.Millisecond, func() {
		if !t.closed.Load() && t.getClient() == client {
			client.RequestKey()
		}
	})
}

func (t *remoteTab) onDialError(err error, gen int32) {
	if t.closed.Load() || t.gen.Load() != gen {
		return
	}
	t.dialing.Store(false)
	t.mgr.closeTab(t, "失败："+err.Error()+" · "+t.addr, colorErr)
	t.mgr.app.logf("连接 %s 失败: %v", t.addr, err)
	addr := t.addr
	t.mgr.ui(func() { t.mgr.app.showConnectError(addr, err) })
}

func (t *remoteTab) onClosed(err error, gen int32) {
	if t.closed.Load() || t.gen.Load() != gen {
		return
	}
	t.stopRecord()
	client := t.getClient()
	t.client.Store(nil)
	t.dialing.Store(false)
	t.mgr.refreshActive()
	t.mgr.closeTab(t, "断开："+err.Error()+" · "+t.addr, colorErr)
	if client != nil {
		s := client.Stats()
		t.mgr.app.logf("与 %s 的连接已断开: %v（最后画面 %dx%d，%.1f FPS，%.0f KB/s，RTT %s）",
			t.addr, err, s.Width, s.Height, s.FPS, s.KBps, s.RTT.Round(time.Millisecond))
	} else {
		t.mgr.app.logf("与 %s 的连接已断开: %v", t.addr, err)
	}
}

// disconnect drops the current client and leaves this tab reusable.
func (t *remoteTab) disconnect() {
	t.cancelDial.Store(true)
	t.setDialCancel(nil)
	t.dialing.Store(false)
	t.gen.Add(1)
	if t.statsStop != nil {
		close(t.statsStop)
		t.statsStop = nil
	}
	t.stopRecord()
	if client := t.client.Swap(nil); client != nil {
		go client.Close()
	}
	if peer := t.livePeer; peer != "" {
		t.livePeer = ""
		t.mgr.app.noteDisconnected(peer)
	}
	t.page.SetTitle(t.addr + "（已断开）")
	t.setStatus("已断开", colorIdle)
	t.screen.clear("已断开")
	t.mgr.refreshActive()
	t.mgr.updateClientStatus()
}

// reuse prepares a disconnected tab for a new address.
func (t *remoteTab) reuse(addr string) {
	t.addr = addr
	t.cancelDial.Store(false)
	t.dialing.Store(false)
	t.monitors = nil
	t.monitorIndex = -1
	t.updateMonitorLabel()
	if t.privacyBtn != nil {
		t.privacyBtn.SetVisible(false)
	}
	if t.lockBtn != nil {
		t.lockBtn.SetVisible(false)
	}
	t.lockAvail = false
	t.setMobile(false)
	if t.monitorBtn != nil {
		t.monitorBtn.SetEnabled(false)
	}
	t.page.SetTitle(addr)
	t.screen.clear("正在连接…")
	t.setStatus("正在连接 "+addr, colorIdle)
}

func (t *remoteTab) startStats(client *session.Client) {
	if t.statsStop != nil {
		close(t.statsStop)
	}
	stop := make(chan struct{})
	t.statsStop = stop
	go func() {
		ticker := time.NewTicker(time.Second)
		defer ticker.Stop()
		for {
			select {
			case <-stop:
				return
			case <-ticker.C:
				stats := client.Stats()
				t.mgr.ui(func() {
					if t.closed.Load() || t.getClient() != client {
						return
					}
					line, tip := statsText(stats, t.screen.displayScale(), t.monitorText())
					if al, at := audioNote(client.AudioStatus()); at != "" {
						tip += "\n" + at
						if al != "" {
							// First, so the one-line badge never cuts it off.
							line = al + " · " + line
						}
					}
					if f, ok := client.HostFeatures(); ok {
						t.lockAvail = f&session.FeatureLock != 0
						t.setMobile(f&session.FeatureMobile != 0)
					} else {
						t.lockAvail = false
						t.setMobile(false)
					}
					if pl, pt := t.updatePrivacy(client.PrivacyStatus()); pt != "" {
						tip += "\n" + pt
						if pl != "" {
							line = pl + " · " + line
						}
					}
					// v1.19.1: say why the picture does not come / froze
					// (host locked without the service, display off).
					st := client.ScreenState()
					if short := session.ScreenStateShort(st); short != "" {
						line = short + " · " + line
						tip = "画面：" + session.ScreenStateText(st) + "\n" + tip
					}
					t.screen.setScreenState(session.ScreenStateText(st))
					t.setStatus(line, colorOK)
					t.statusTip = tip
					if t.status != nil {
						_ = t.status.SetToolTipText(tip)
					}
				})
			}
		}
	}()
}

func (t *remoteTab) monitorText() string {
	if len(t.monitors) <= 1 {
		return "单屏"
	}
	if t.monitorIndex < 0 {
		return "全部屏幕"
	}
	return fmt.Sprintf("屏幕 %d/%d", t.monitorIndex+1, len(t.monitors))
}

// dialTarget is what a tab connects to: a LAN "ip:port" in label, or the
// public room described by public.
type dialTarget struct {
	label  string
	public *transport.Config
	// For the recent connections list: the normalised peer and whether to
	// remember the password.
	peer     string
	remember bool
}

// setDialCancel stores the cancel func of an in-flight public dial; passing
// nil cancels and forgets the previous one.
func (t *remoteTab) setDialCancel(cancel context.CancelFunc) {
	t.dialMu.Lock()
	prev := t.dialCancel
	t.dialCancel = cancel
	t.dialMu.Unlock()
	if cancel == nil && prev != nil {
		prev()
	}
}

// --- v1.30 toolbar menus and phone buttons ------------------------------------

// attachClick wires f to b and returns it, so a combined menu can run the
// same action as the (hidden) button.
func attachClick(b *walk.PushButton, f func()) func() {
	if b != nil {
		b.Clicked().Attach(f)
	}
	return f
}

func newNavButton(parent walk.Container, text, tip string, f func()) *walk.PushButton {
	b, _ := walk.NewPushButton(parent)
	if b == nil {
		return nil
	}
	b.SetText(text)
	b.SetToolTipText(tip)
	b.SetVisible(false)
	b.Clicked().Attach(f)
	return b
}

// menuAnchor is where a setting's dropdown opens: its own button when shown,
// otherwise the 「画面 ▼」 button it now lives under.
func (t *remoteTab) menuAnchor(b *walk.PushButton) *walk.PushButton {
	if b != nil && b.Visible() {
		return b
	}
	if t.viewBtn != nil {
		return t.viewBtn
	}
	return b
}

func (t *remoteTab) showViewMenu() {
	names := []string{"流畅", "均衡", "清晰"}
	q := ""
	if t.quality >= 0 && t.quality < len(names) {
		q = names[t.quality]
	}
	res := ""
	if t.resIndex >= 0 && t.resIndex < len(resolutionChoices) {
		res = resolutionChoices[t.resIndex].label
	}
	color := "关"
	if t.trueColor {
		color = "开"
	}
	items := []string{
		"画质：" + q + " ▸",
		"分辨率：" + res + " ▸",
		fmt.Sprintf("帧率：%d ▸", t.fps),
		"码率：" + kbpsLabel(t.maxKbps) + " ▸",
		"真彩：" + color + "（点击切换）",
	}
	actions := []func(){t.onQuality, t.onRes, t.onFPS, t.onKbps, t.onColor}
	if len(t.monitors) > 1 && t.monitorBtn != nil {
		items = append(items, t.monitorBtn.Text()+"（点击切换下一个）")
		actions = append(actions, t.cycleMonitor)
	}
	idx := t.mgr.showMenu(t.viewBtn, items, -1)
	if idx >= 0 && idx < len(actions) && actions[idx] != nil {
		actions[idx]()
	}
}

func (t *remoteTab) showOpsMenu() {
	items := []string{"发送 Ctrl+Alt+Del"}
	actions := []func(){t.onSAS}
	if t.lockAvail {
		items = append(items, "锁定对方电脑（Win+L）")
		actions = append(actions, t.onLock)
	}
	idx := t.mgr.showMenu(t.opsBtn, items, -1)
	if idx >= 0 && idx < len(actions) && actions[idx] != nil {
		actions[idx]()
	}
}

// setMobile shows the phone buttons instead of 「操作 ▼」 for a phone host.
func (t *remoteTab) setMobile(v bool) {
	if t.isMobile == v && (t.opsBtn == nil || t.opsBtn.Visible() == !v) {
		return
	}
	t.isMobile = v
	for _, b := range []*walk.PushButton{t.backBtn, t.homeBtn, t.recentBtn} {
		if b != nil {
			b.SetVisible(v)
		}
	}
	if t.opsBtn != nil {
		t.opsBtn.SetVisible(!v)
	}
}

// sendNavKey presses and releases one key on the phone.
func (t *remoteTab) sendNavKey(vk uint16, extended bool) {
	client := t.getClient()
	if client == nil {
		return
	}
	client.SendKey(session.KeyEvent{Down: true, VK: vk, Extended: extended})
	client.SendKey(session.KeyEvent{Down: false, VK: vk, Extended: extended})
}
