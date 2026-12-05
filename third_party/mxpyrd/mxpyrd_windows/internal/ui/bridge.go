//go:build windows

package ui

import (
	"errors"
	"os"
	"runtime"
	"sort"
	"sync"
	"syscall"
	"time"

	"github.com/lxn/walk"
	"github.com/lxn/win"

	"mxpyrd/internal/hostnet"
)

// Headless keeps the walk main window hidden: the Wails shell
// (internal/wailsui, v2.0) shows the main window and settings and drives the
// App through the UI* methods below. Everything else (session windows, file
// transfer, log, host panel, prompts) is still walk, on the walk thread.
var Headless bool

// ErrBusy is returned when the walk thread did not answer in time (a native
// message box is open, or the program is closing).
var ErrBusy = errors.New("界面正忙")

// call runs f on the walk thread and waits for it.
func (a *App) call(timeout time.Duration, f func()) error {
	done := make(chan struct{})
	var once sync.Once
	a.mw.Synchronize(func() {
		defer once.Do(func() { close(done) })
		f()
	})
	select {
	case <-done:
		return nil
	case <-time.After(timeout):
		a.dumpHang()
		return ErrBusy
	}
}

var hangDumped sync.Once

// dumpHang writes every goroutine's stack to the log the first time the
// walk thread does not answer, so a hang can be found from the log.
func (a *App) dumpHang() {
	hangDumped.Do(func() {
		buf := make([]byte, 1<<20)
		n := runtime.Stack(buf, true)
		a.logf("界面线程无响应，诊断信息（请把日志发给开发者）：\n%s", buf[:n])
	})
}

// Do runs f on the walk thread without waiting.
func (a *App) Do(f func()) { a.mw.Synchronize(f) }

// UIState is what the Wails main window shows.
type UIState struct {
	HostOnly     bool       `json:"hostOnly"`
	Version      string     `json:"version"`
	IDCaption    string     `json:"idCaption"`
	ID           string     `json:"id"`
	IsLAN        bool       `json:"isLan"`
	Password     string     `json:"password"`
	PwdFixed     bool       `json:"pwdFixed"`
	CanNewPwd    bool       `json:"canNewPwd"`
	LanInfo      string     `json:"lanInfo"`
	HostStatus   string     `json:"hostStatus"`
	HostTone     string     `json:"hostTone"`
	HostTip      string     `json:"hostTip"`
	HostButton   string     `json:"hostButton"`
	ClientStatus string     `json:"clientStatus"`
	Notice       UINotice   `json:"notice"`
	ClientTone   string     `json:"clientTone"`
	ClientTip    string     `json:"clientTip"`
	Live         int        `json:"live"`
	Recents      []UIRecent `json:"recents"`
}

// UIRecent is one row of the recent connections.
type UIRecent struct {
	Peer    string `json:"peer"`
	Display string `json:"display"`
	Name    string `json:"name"`
	Ago     string `json:"ago"`
	Count   int    `json:"count"`
	HasPwd  bool   `json:"hasPwd"`
	Live    bool   `json:"live"`
	IsLAN   bool   `json:"isLan"`
}

func toneOf(c walk.Color) string {
	switch c {
	case colorOK:
		return "ok"
	case colorErr:
		return "err"
	case colorIdle:
		return "idle"
	}
	return "busy"
}

func statusOf(s statusLabel) (text, tone, tip string) {
	switch v := s.(type) {
	case *statusBadge:
		return v.text, toneOf(v.color), v.tip
	case *walk.Label:
		return v.Text(), toneOf(v.TextColor()), v.ToolTipText()
	}
	return "", "idle", ""
}

// UIState reads the current state of the (hidden) walk main window.
func (a *App) UIState() (UIState, error) {
	var st UIState
	err := a.call(3*time.Second, func() {
		st.HostOnly = hostOnly
		st.Version = a.version
		st.IDCaption = a.idCaption.Text()
		st.ID = a.idText.Text()
		st.IsLAN = !a.publicEnabled()
		st.Password = a.hostPwd
		st.PwdFixed = a.fixedPwd
		st.CanNewPwd = !a.fixedPwd && !a.tempActive
		st.LanInfo = a.lanInfo.Text()
		st.HostStatus, st.HostTone, st.HostTip = statusOf(a.hostStatus)
		st.HostButton = a.hostBtn.Text()
		if a.clientStatus != nil {
			st.ClientStatus, st.ClientTone, st.ClientTip = statusOf(a.clientStatus)
		}
		st.Notice = a.notices["main"]
		st.Live = a.liveTotal()
		if a.recents != nil {
			live := a.livePeers()
			now := time.Now()
			for _, e := range a.recents.list() {
				_, has := a.recents.password(e.Peer)
				st.Recents = append(st.Recents, UIRecent{
					Peer: e.Peer, Display: e.display(), Name: e.Name,
					Ago: ago(e.Last, now), Count: e.Count, HasPwd: has,
					Live: live[e.Peer], IsLAN: !isAllDigits(e.Peer),
				})
			}
		}
	})
	return st, err
}

// UIConnect fills the connect fields and starts a desktop (or file-only)
// connection exactly as the 连接 / 文件传输 buttons do.
func (a *App) UIConnect(peer, pwd string, remember, files bool) {
	a.Do(func() {
		if a.peerEdit == nil {
			return
		}
		a.peerPasting = true
		_ = a.peerEdit.SetText(peer)
		a.peerLastLen = len(a.peerEdit.Text())
		a.peerPasting = false
		_ = a.peerPwdEdit.SetText(pwd)
		a.rememberPwd.SetChecked(remember)
		if files {
			a.connectFiles()
		} else {
			a.connectRemote()
		}
	})
}

// UIFill is what selecting a recent connection puts into the fields.
type UIFill struct {
	Peer     string `json:"peer"`
	Password string `json:"password"`
	Remember bool   `json:"remember"`
}

// UIFillRecent selects a recent connection.
func (a *App) UIFillRecent(peer string) (UIFill, error) {
	var f UIFill
	err := a.call(3*time.Second, func() {
		if a.recents == nil {
			return
		}
		for _, e := range a.recents.list() {
			if e.Peer == peer {
				a.fillFromRecent(e)
				f = UIFill{Peer: a.peerEdit.Text(), Password: a.peerPwdEdit.Text(), Remember: a.rememberPwd.Checked()}
				return
			}
		}
	})
	return f, err
}

// UIRecentAction changes a recent connection: rename, forget (password) or
// remove.
func (a *App) UIRecentAction(peer, action, name string) {
	a.Do(func() {
		if a.recents == nil {
			return
		}
		var err error
		switch action {
		case "rename":
			err = a.recents.rename(peer, name)
		case "forget":
			err = a.recents.forgetPassword(peer)
		case "remove":
			err = a.recents.remove(peer)
		}
		if err != nil {
			a.logf("保存最近连接失败：%v", err)
		}
		a.refreshRecent()
	})
}

// UINewPassword is the 换一个 button.
func (a *App) UINewPassword() {
	a.Do(func() {
		if a.fixedPwd || a.tempActive {
			return
		}
		a.setHostPassword(randomPassword(10))
		a.logf("已更换访问密码")
	})
}

// UIToggleHost is the 启动 / 停止 button.
func (a *App) UIToggleHost() { a.Do(a.toggleHost) }

// UICopyInfo copies the ID (or IP) and password like the 复制 button.
func (a *App) UICopyInfo() { a.Do(a.copyConnectionInfo) }

// UIOpenLog opens the log window.
func (a *App) UIOpenLog() { a.Do(a.openLogWindow) }

// UIOpenAbout opens the About dialog.
func (a *App) UIOpenAbout() { a.Do(a.openAbout) }

// UIClose closes the program like closing the old main window.
func (a *App) UIClose() {
	a.Do(func() { a.mw.Close() })
	// test6: if the walk thread is stuck (e.g. a dialog nobody can see),
	// the close above never runs; quit anyway instead of leaving a window
	// only Task Manager can end.
	closeWatch.Do(func() {
		time.AfterFunc(8*time.Second, func() {
			a.logf("退出超时（界面线程无响应），强制退出")
			os.Exit(0)
		})
	})
}

var closeWatch sync.Once

// FormattedID formats a numeric ID with spaces (for the page).
func FormattedID(id string) string { return hostnet.FormatID(id) }

// ---- settings ----

// SetItem is one control of the settings form, read from the hidden walk
// settings dialog so both front ends share the same options, defaults,
// validation and saving (applySettings).
type SetItem struct {
	ID       int      `json:"id"`
	Kind     string   `json:"kind"` // label, section, check, combo, edit, button
	Text     string   `json:"text"`
	Checked  bool     `json:"checked,omitempty"`
	Items    []string `json:"items,omitempty"`
	Index    int      `json:"index"`
	Enabled  bool     `json:"enabled"`
	Password bool     `json:"password,omitempty"`
	Cue      string   `json:"cue,omitempty"`
	Tip      string   `json:"tip,omitempty"`
	Narrow   bool     `json:"narrow,omitempty"`
}

// SetRow is one line of controls.
type SetRow struct {
	Items []SetItem `json:"items"`
}

// SetPage is one category (通用 / 安全 / 网络 / 音视频).
type SetPage struct {
	Title string   `json:"title"`
	Rows  []SetRow `json:"rows"`
}

// SetForm is the whole settings form.
type SetForm struct {
	Pages   []SetPage `json:"pages"`
	Err     string    `json:"err"`
	CfgPath string    `json:"cfgPath"`
}

type settingsSession struct {
	dlg    *walk.Dialog
	f      *settingsForm
	titles []string
	pages  []*walk.Composite
	ids    map[int]walk.Widget
}

func ownVisible(w walk.Widget) bool {
	return win.GetWindowLong(w.Handle(), win.GWL_STYLE)&win.WS_VISIBLE != 0
}

func (s *settingsSession) leaf(w walk.Widget) (SetItem, bool) {
	if !ownVisible(w) {
		return SetItem{}, false
	}
	id := len(s.ids) + 1
	it := SetItem{ID: id, Enabled: w.Enabled(), Tip: w.ToolTipText()}
	switch v := w.(type) {
	case *walk.Label:
		it.Kind = "label"
		it.Text = v.Text()
		if it.Text == "" {
			return it, false
		}
		if fnt := v.Font(); fnt != nil && fnt.Style()&walk.FontBold != 0 {
			it.Kind = "section"
		}
	case *walk.CheckBox:
		it.Kind = "check"
		it.Text = v.Text()
		it.Checked = v.Checked()
	case *walk.ComboBox:
		it.Kind = "combo"
		if items, ok := v.Model().([]string); ok {
			it.Items = items
		}
		it.Index = v.CurrentIndex()
	case *walk.LineEdit:
		it.Kind = "edit"
		it.Text = v.Text()
		it.Password = v.PasswordMode()
		it.Cue = v.CueBanner()
		if mx := v.MaxSizePixels().Width; mx > 0 && mx < v.IntFrom96DPI(80) {
			it.Narrow = true
		}
	case *walk.PushButton:
		it.Kind = "button"
		it.Text = v.Text()
	default:
		return it, false
	}
	s.ids[id] = w
	return it, true
}

// flatten collects the visible leaves of w, left to right.
func (s *settingsSession) flatten(w walk.Widget, out *[]SetItem) {
	if c, ok := w.(walk.Container); ok && !isLeafContainer(w) {
		if !ownVisible(w) {
			return
		}
		for _, ch := range s.ordered(c) {
			s.flatten(ch, out)
		}
		return
	}
	if it, ok := s.leaf(w); ok {
		*out = append(*out, it)
	}
}

func isLeafContainer(w walk.Widget) bool {
	switch w.(type) {
	case *walk.ComboBox, *walk.LineEdit:
		return true
	}
	return false
}

// ordered returns the children of c in reading order (grid cells by row
// and column, box layouts in order).
func (s *settingsSession) ordered(c walk.Container) []walk.Widget {
	list := c.Children()
	var ws []walk.Widget
	for i := 0; i < list.Len(); i++ {
		ws = append(ws, list.At(i))
	}
	if g, ok := c.Layout().(*walk.GridLayout); ok {
		sort.SliceStable(ws, func(i, j int) bool {
			ri, _ := g.Range(ws[i])
			rj, _ := g.Range(ws[j])
			if ri.Y != rj.Y {
				return ri.Y < rj.Y
			}
			return ri.X < rj.X
		})
	}
	return ws
}

// rows turns a page (or a vertical container) into lines.
func (s *settingsSession) rows(c walk.Container, out *[]SetRow) {
	switch l := c.Layout().(type) {
	case *walk.GridLayout:
		byY := map[int][]walk.Widget{}
		var ys []int
		for _, w := range s.ordered(c) {
			r, _ := l.Range(w)
			y := r.Y
			if _, ok := byY[y]; !ok {
				ys = append(ys, y)
			}
			byY[y] = append(byY[y], w)
		}
		sort.Ints(ys)
		for _, y := range ys {
			var items []SetItem
			for _, w := range byY[y] {
				s.flatten(w, &items)
			}
			if len(items) > 0 {
				*out = append(*out, SetRow{Items: items})
			}
		}
		return
	case *walk.BoxLayout:
		if l.Orientation() == walk.Horizontal {
			var items []SetItem
			s.flatten(c.(walk.Widget), &items)
			if len(items) > 0 {
				*out = append(*out, SetRow{Items: items})
			}
			return
		}
	}
	for _, w := range s.ordered(c) {
		if !ownVisible(w) {
			continue
		}
		if cc, ok := w.(walk.Container); ok && !isLeafContainer(w) {
			s.rows(cc, out)
			continue
		}
		if it, ok := s.leaf(w); ok {
			*out = append(*out, SetRow{Items: []SetItem{it}})
		}
	}
}

func (s *settingsSession) form(a *App) SetForm {
	s.ids = map[int]walk.Widget{}
	var f SetForm
	for i, p := range s.pages {
		pg := SetPage{Title: s.titles[i]}
		for _, w := range s.ordered(p) {
			if !ownVisible(w) {
				continue
			}
			if cc, ok := w.(walk.Container); ok && !isLeafContainer(w) {
				s.rows(cc, &pg.Rows)
				continue
			}
			if it, ok := s.leaf(w); ok {
				pg.Rows = append(pg.Rows, SetRow{Items: []SetItem{it}})
			}
		}
		f.Pages = append(f.Pages, pg)
	}
	if s.f.errText != nil {
		f.Err = s.f.errText.Text()
	}
	if a.fileCfg != nil {
		f.CfgPath = a.fileCfg.path
	}
	return f
}

func (a *App) closeSettingsSession() {
	if a.setSess != nil {
		a.setSess.dlg.Dispose()
		a.setSess = nil
		a.svcStatus = nil
	}
}

// UISettingsOpen builds a fresh (hidden) settings dialog and returns its
// form.
func (a *App) UISettingsOpen() (SetForm, error) {
	var f SetForm
	err := a.call(5*time.Second, func() {
		a.closeSettingsSession()
		a.settingsSink = func(dlg *walk.Dialog, form *settingsForm, titles []string, pages []*walk.Composite) {
			a.setSess = &settingsSession{dlg: dlg, f: form, titles: titles, pages: pages}
		}
		a.openSettings()
		a.settingsSink = nil
		if a.setSess != nil {
			f = a.setSess.form(a)
		}
	})
	return f, err
}

// UISettingsSet changes one control (check box: "true"/"false", combo:
// index, edit: text) and returns the form again (other controls may have
// been enabled or disabled by it).
func (a *App) UISettingsSet(id int, value string) (SetForm, error) {
	var f SetForm
	err := a.call(3*time.Second, func() {
		s := a.setSess
		if s == nil {
			return
		}
		switch w := s.ids[id].(type) {
		case *walk.CheckBox:
			w.SetChecked(value == "true")
		case *walk.ComboBox:
			idx := 0
			for _, ch := range value {
				if ch < '0' || ch > '9' {
					break
				}
				idx = idx*10 + int(ch-'0')
			}
			_ = w.SetCurrentIndex(idx)
		case *walk.LineEdit:
			_ = w.SetText(value)
		}
		f = s.form(a)
	})
	return f, err
}

// UISettingsClick presses a button of the form (系统服务 管理…, 显示, 生成,
// 打开目录…). The hidden dialog is moved so the button sits under the mouse,
// so a popup menu opens where the user clicked.
func (a *App) UISettingsClick(id int) (SetForm, error) {
	var f SetForm
	err := a.call(10*time.Minute, func() {
		s := a.setSess
		if s == nil {
			return
		}
		b, ok := s.ids[id].(*walk.PushButton)
		if !ok {
			return
		}
		var pt win.POINT
		var br, dr win.RECT
		if win.GetCursorPos(&pt) && win.GetWindowRect(b.Handle(), &br) && win.GetWindowRect(s.dlg.Handle(), &dr) {
			x := dr.Left + (pt.X - br.Left) - (br.Right-br.Left)/2
			y := dr.Top + (pt.Y - br.Top) - (br.Bottom-br.Top)/2
			win.SetWindowPos(s.dlg.Handle(), 0, x, y, 0, 0, win.SWP_NOSIZE|win.SWP_NOZORDER|win.SWP_NOACTIVATE)
		}
		b.WndProc(b.Handle(), win.WM_COMMAND, uintptr(win.BN_CLICKED)<<16, 0)
		if a.setSess == s {
			f = s.form(a)
		}
	})
	return f, err
}

// UISettingsSave validates and saves like 确定. It returns an error message,
// or "" when saved.
func (a *App) UISettingsSave() (string, error) {
	msg := ""
	err := a.call(30*time.Second, func() {
		s := a.setSess
		if s == nil {
			return
		}
		if msg = a.applySettings(s.f); msg == "" {
			a.closeSettingsSession()
		}
	})
	return msg, err
}

// UISettingsClose drops the hidden dialog (取消).
func (a *App) UISettingsClose() { a.Do(a.closeSettingsSession) }

// UIShowClassic shows the old walk main window, used when the Wails window
// cannot start (no WebView2).
func (a *App) UIShowClassic() {
	a.Do(func() {
		centerOnScreen(a.mw)
		a.mw.Show()
	})
}

// OpenLogHook and OpenAboutHook, when set (Wails front end), replace the
// walk log window and About dialog, so every way of opening them (main
// window, tray) shows the new pages.
var (
	OpenLogHook   func()
	OpenAboutHook func()
)

// UILog is a page of the run log for the Wails log window.
type UILog struct {
	Lines []string `json:"lines"`
	Seq   int      `json:"seq"`
	Reset bool     `json:"reset"`
	Path  string   `json:"path"`
}

// UILogSince returns the lines logged after seq (0 = everything kept).
func (a *App) UILogSince(seq int) UILog {
	a.logMu.Lock()
	defer a.logMu.Unlock()
	first := a.logSeq - len(a.logLines)
	out := UILog{Seq: a.logSeq, Path: a.logPath}
	if seq < first || seq > a.logSeq {
		out.Reset = true
		seq = first
	}
	out.Lines = append([]string(nil), a.logLines[seq-first:]...)
	return out
}

// UIOpenLogDir opens the log folder in Explorer.
func (a *App) UIOpenLogDir() {
	if dir, err := logDir(); err == nil {
		_ = openPath(dir)
	}
}

// UIAboutInfo is what the About page shows.
type UIAboutInfo struct {
	Name    string      `json:"name"`
	Version string      `json:"version"`
	Author  string      `json:"author"`
	Links   [][2]string `json:"links"`
	Notices string      `json:"notices"`
}

// UIAbout returns the About texts (same as the old dialog).
func (a *App) UIAbout() UIAboutInfo {
	return UIAboutInfo{
		Name: aboutName, Version: a.version, Author: aboutAuthor,
		Links:   [][2]string{{"官网", aboutSite}, {"GitHub 地址", aboutGitHub}, {"漏洞报告", aboutVulnLink}},
		Notices: aboutNotices,
	}
}

// UIOpenLink opens one of the About links in the browser (only those).
func (a *App) UIOpenLink(url string) {
	for _, u := range []string{aboutSite, aboutGitHub, aboutVulnLink} {
		if url == u {
			_ = openPath(u)
		}
	}
}

// UICopyText puts text on the clipboard.
func (a *App) UICopyText(text string) {
	a.Do(func() { _ = a.clipboard.SetText(text) })
}

// UINotice is a message the page shows as a dialog (v2.0 test5): a native
// message box on the hidden walk window was invisible and held the walk
// thread, so the page froze on its last state (「正在连接」).
type UINotice struct {
	Seq   int    `json:"seq"`
	Title string `json:"title"`
	Text  string `json:"text"`
	Warn  bool   `json:"warn"`
}

var noticeSeq int

// NoticeHook brings the window of a new message to the front (Wails).
var NoticeHook func(where string)

// msgBox shows a message. Headless: an OK message goes to the page of
// where ("main" or "remote") and returns at once; a yes/no question is a
// top-most native box without the hidden owner.
func (a *App) msgBox(where, title, text string, style walk.MsgBoxStyle) int {
	if !Headless {
		var owner walk.Form = a.mw
		if where == "remote" && a.sessions != nil && a.sessions.win != nil {
			owner = a.sessions.win
		}
		return walk.MsgBox(owner, title, text, style)
	}
	if style&(walk.MsgBoxYesNo|walk.MsgBoxOKCancel|walk.MsgBoxYesNoCancel) != 0 {
		t, _ := syscall.UTF16PtrFromString(text)
		c, _ := syscall.UTF16PtrFromString(title)
		return int(win.MessageBox(0, t, c, uint32(style)|win.MB_TOPMOST|win.MB_SETFOREGROUND|win.MB_TASKMODAL))
	}
	if a.notices == nil {
		a.notices = map[string]UINotice{}
	}
	noticeSeq++
	if NoticeHook != nil {
		go NoticeHook(where)
	}
	a.notices[where] = UINotice{Seq: noticeSeq, Title: title, Text: text,
		Warn: style&(walk.MsgBoxIconWarning|walk.MsgBoxIconError) != 0}
	return walk.DlgCmdOK
}
