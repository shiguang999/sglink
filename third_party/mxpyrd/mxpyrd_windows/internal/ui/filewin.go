//go:build windows

package ui

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"net"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/lxn/walk"
	winapi "github.com/lxn/win"

	"mxpyrd/internal/session"
	"mxpyrd/internal/transport"
)

// fileWindow is the "文件传输 - <peer>" window (v1.17.0): this computer on
// the left, the remote one on the right, the transfer queue below. It uses
// its own file-transfer-only connection (no picture, no input on the host),
// dialled the same way as a remote desktop tab: LAN direct for an IP, P2P
// first and the relay as fallback for an ID, with the same password
// handshake and encryption.
type fileWindow struct {
	app      *App
	win      *walk.MainWindow
	peer     string
	target   dialTarget
	password string

	client  atomic.Pointer[session.FileClient]
	via     string // 局域网直连 / P2P / 中转
	dialing bool
	closed  atomic.Bool
	ever    bool // connected at least once
	// livePeer is the recent-list key while connected (v1.20).
	livePeer string

	local, remote *filePane

	queueTV    *walk.TableView
	queue      *queueModel
	cancelBtn  *walk.PushButton
	retryBtn   *walk.PushButton
	clearBtn   *walk.PushButton
	statusText *walk.Label
	reconnBtn  *walk.PushButton

	jobsMu sync.Mutex
	wake   chan struct{}
	stop   chan struct{}

	// v2.0 Wails front end (bridge_files.go): id names the window; preset
	// and confirmed answer the next name prompt / delete question; conflict
	// is the 目标已存在 question waiting for the page.
	id        int
	preset    *string
	confirmed bool
	conflict  *uiConflict
}

// openFileWindow opens a file transfer window and starts connecting.
func (a *App) openFileWindow(target dialTarget, password string) {
	w := &fileWindow{
		app:      a,
		peer:     target.label,
		target:   target,
		password: password,
		wake:     make(chan struct{}, 1),
		stop:     make(chan struct{}),
	}
	if err := w.build(); err != nil {
		a.logf("打开文件传输窗口失败：%v", err)
		a.setClientStatus("打开文件传输窗口失败", colorErr)
		return
	}
	if a.fileWins == nil {
		a.fileWins = map[*fileWindow]bool{}
	}
	a.fileWins[w] = true
	a.fileSeq++
	w.id = a.fileSeq
	if Headless && OpenFileHook != nil {
		go OpenFileHook(w.id, w.peer)
	}
	go w.worker()
	go w.ticker()
	w.connect()
}

func (w *fileWindow) ui(f func()) {
	if w.app != nil && w.app.mw != nil {
		w.app.mw.Synchronize(func() {
			if w.closed.Load() {
				return
			}
			f()
		})
	}
}

func (w *fileWindow) logf(format string, args ...interface{}) {
	w.app.logf(format, args...)
}

func (w *fileWindow) build() error {
	win, err := walk.NewMainWindow()
	if err != nil {
		return err
	}
	w.win = win
	_ = win.SetTitle("文件传输 - " + w.peer)
	if icon, ierr := walk.NewIconFromResourceId(2); ierr == nil {
		_ = win.SetIcon(icon)
	}
	_ = win.SetSize(walk.Size{Width: 1180, Height: 780})
	modern := w.app.theme.modern
	if modern {
		if w.app.windowBrush != nil {
			win.SetBackground(w.app.windowBrush)
		}
		if w.app.bodyFont != nil {
			win.SetFont(w.app.bodyFont)
		}
	}
	root := walk.NewVBoxLayout()
	_ = root.SetMargins(walk.Margins{HNear: 10, VNear: 10, HFar: 10, VFar: 6})
	_ = root.SetSpacing(8)
	if err := win.SetLayout(root); err != nil {
		win.Dispose()
		return err
	}

	// Panes: 远程 | 下载/上传 | 本机.
	panes, _ := walk.NewComposite(win)
	pl := walk.NewHBoxLayout()
	_ = pl.SetMargins(walk.Margins{})
	_ = pl.SetSpacing(8)
	_ = panes.SetLayout(pl)
	w.remote = w.newPane(panes, true)
	mid, _ := walk.NewComposite(panes)
	ml := walk.NewVBoxLayout()
	_ = ml.SetMargins(walk.Margins{})
	_ = ml.SetSpacing(10)
	_ = mid.SetLayout(ml)
	_, _ = walk.NewVSpacer(mid)
	downBtn, _ := walk.NewPushButton(mid)
	downBtn.SetText("下载 →")
	downBtn.SetToolTipText("把左边选中的远程文件或文件夹下载到右边的本机文件夹")
	upBtn, _ := walk.NewPushButton(mid)
	upBtn.SetText("← 上传")
	upBtn.SetToolTipText("把右边选中的本机文件或文件夹传到左边的远程文件夹")
	for _, b := range []*walk.PushButton{downBtn, upBtn} {
		_ = b.SetMinMaxSize(walk.Size{Width: 96, Height: 34}, walk.Size{Width: 110, Height: 40})
	}
	_, _ = walk.NewVSpacer(mid)
	_ = pl.SetStretchFactor(w.remote.box, 1)
	_ = pl.SetStretchFactor(mid, 0)
	w.local = w.newPane(panes, false)
	_ = pl.SetStretchFactor(w.local.box, 1)
	upBtn.Clicked().Attach(w.uploadSelected)
	downBtn.Clicked().Attach(w.downloadSelected)

	// Transfer queue.
	qbox, _ := walk.NewGroupBox(win)
	_ = qbox.SetTitle("传输队列")
	ql := walk.NewHBoxLayout()
	_ = ql.SetMargins(walk.Margins{HNear: 8, VNear: 6, HFar: 8, VFar: 8})
	_ = ql.SetSpacing(8)
	_ = qbox.SetLayout(ql)
	w.queueTV, _ = walk.NewTableView(qbox)
	_ = w.queueTV.SetMultiSelection(true)
	for _, c := range []struct {
		title string
		width int
		right bool
	}{{"文件", 330, false}, {"方向", 70, false}, {"大小", 90, true}, {"进度", 70, true}, {"速度", 100, true}, {"状态", 300, false}} {
		col := walk.NewTableViewColumn()
		_ = col.SetTitle(c.title)
		_ = col.SetWidth(c.width)
		if c.right {
			_ = col.SetAlignment(walk.AlignFar)
		}
		_ = w.queueTV.Columns().Add(col)
	}
	w.queue = &queueModel{}
	_ = w.queueTV.SetModel(w.queue)
	_ = ql.SetStretchFactor(w.queueTV, 1)
	qbtns, _ := walk.NewComposite(qbox)
	qbl := walk.NewVBoxLayout()
	_ = qbl.SetMargins(walk.Margins{})
	_ = qbl.SetSpacing(6)
	_ = qbtns.SetLayout(qbl)
	w.cancelBtn, _ = walk.NewPushButton(qbtns)
	w.cancelBtn.SetText("取消")
	w.cancelBtn.SetToolTipText("取消选中的传输（没有选中时取消正在进行的那个）；已收到的部分保留，之后可续传")
	w.retryBtn, _ = walk.NewPushButton(qbtns)
	w.retryBtn.SetText("重试")
	w.retryBtn.SetToolTipText("重新排队选中的失败、取消或中断的传输，会从断点续传")
	w.clearBtn, _ = walk.NewPushButton(qbtns)
	w.clearBtn.SetText("清除已完成")
	_, _ = walk.NewVSpacer(qbtns)
	for _, b := range []*walk.PushButton{w.cancelBtn, w.retryBtn, w.clearBtn} {
		_ = b.SetMinMaxSize(walk.Size{Width: 96}, walk.Size{Width: 120})
	}
	w.cancelBtn.Clicked().Attach(w.cancelSelected)
	w.retryBtn.Clicked().Attach(w.retrySelected)
	w.clearBtn.Clicked().Attach(w.clearFinished)
	_ = qbox.SetMinMaxSize(walk.Size{Height: 180}, walk.Size{Height: 250})

	// Status bar: connection state and path type.
	bar, _ := walk.NewComposite(win)
	bl := walk.NewHBoxLayout()
	_ = bl.SetMargins(walk.Margins{HNear: 2, VNear: 0, HFar: 2, VFar: 0})
	_ = bl.SetSpacing(8)
	_ = bar.SetLayout(bl)
	w.statusText, _ = walk.NewLabel(bar)
	w.statusText.SetText("正在连接 " + w.peer + " …")
	_ = w.statusText.SetTextAlignment(walk.AlignNear)
	_, _ = walk.NewHSpacer(bar)
	w.reconnBtn, _ = walk.NewPushButton(bar)
	w.reconnBtn.SetText("重新连接")
	w.reconnBtn.SetVisible(false)
	w.reconnBtn.Clicked().Attach(w.connect)

	_ = root.SetStretchFactor(panes, 3)
	_ = root.SetStretchFactor(qbox, 1)
	_ = root.SetStretchFactor(bar, 0)

	if modern {
		for _, c := range []walk.Container{panes, qbox, bar, mid, qbtns} {
			if cc, ok := c.(*walk.Composite); ok && w.app.windowBrush != nil {
				cc.SetBackground(w.app.windowBrush)
			}
		}
		applyFontTree(win, w.app.bodyFont)
	}

	// Files dragged from Explorer onto the window are uploaded to the
	// remote folder shown on the right.
	win.DropFiles().Attach(func(files []string) { w.uploadPaths(files) })

	win.Closing().Attach(func(canceled *bool, reason walk.CloseReason) {
		// A secondary MainWindow disposed by walk ends the application;
		// destroy the native window ourselves (like the session window).
		*canceled = true
		w.app.mw.Synchronize(w.close)
	})

	w.local.setButtons(true)
	w.remote.setButtons(false)
	if !Headless {
		centerOnScreen(win)
		win.Show()
		_ = win.BringToTop()
	}
	w.local.navigate(localHome())
	return nil
}

func localHome() string {
	if h, err := os.UserHomeDir(); err == nil && h != "" {
		return h
	}
	return ""
}

// close cancels every transfer, drops the connection and destroys the
// window.
func (w *fileWindow) close() {
	if w.closed.Swap(true) {
		return
	}
	close(w.stop)
	w.jobsMu.Lock()
	for _, j := range w.queue.jobs {
		if j.cancel != nil {
			j.cancel()
		}
	}
	w.jobsMu.Unlock()
	if c := w.client.Swap(nil); c != nil {
		go c.Close()
	}
	w.endLive()
	w.logf("文件传输窗口关闭：%s", w.peer)
	if w.win != nil {
		hwnd := w.win.Handle()
		w.win = nil
		winapi.DestroyWindow(hwnd)
	}
	delete(w.app.fileWins, w)
	if Headless && FileClosedHook != nil {
		go FileClosedHook(w.id)
	}
	w.app.updateClientStatus()
}

func (w *fileWindow) setStatus(text string) {
	if w.statusText != nil {
		w.statusText.SetText(text)
	}
}

// connect dials the peer (again) in file transfer mode.
func (w *fileWindow) connect() {
	if w.dialing || w.closed.Load() {
		return
	}
	if c := w.client.Load(); c != nil {
		return
	}
	w.dialing = true
	w.reconnBtn.SetVisible(false)
	w.setStatus("正在连接 " + w.peer + " …")
	w.logf("文件传输：正在连接 %s …", w.peer)
	target, pwd := w.target, w.password
	go func() {
		c, via, err := w.dial(target, pwd)
		w.ui(func() {
			w.dialing = false
			if err != nil {
				w.logf("文件传输：连接 %s 失败：%v", w.peer, err)
				if !w.ever {
					// First attempt (wrong password, peer offline, old
					// version): report it in the main window and close.
					w.close()
					w.app.reportClient("文件传输失败："+err.Error()+" · "+w.peer, colorErr)
					w.app.showConnectError(w.peer, err)
					return
				}
				w.setStatus("连接失败：" + err.Error())
				w.reconnBtn.SetVisible(true)
				return
			}
			select {
			case <-c.Done():
				w.setStatus("连接已断开")
				w.reconnBtn.SetVisible(true)
				return
			default:
			}
			w.ever = true
			w.via = via
			w.client.Store(c)
			w.remote.sep = c.Hello().Sep
			w.setStatus(fmt.Sprintf("已连接 %s · %s · 文件传输（不传画面）", w.peer, via))
			w.logf("文件传输：已连接 %s（%s）", w.peer, via)
			w.livePeer = w.target.peer
			w.app.noteConnected(w.target, w.password)
			w.app.updateClientStatus()
			w.remote.setButtons(true)
			start := w.remote.path
			if start == "" {
				start = c.Hello().Home
			}
			w.remote.navigate(start)
			w.kick()
		})
	}()
}

// dial reaches the peer the same way a remote desktop tab does and opens a
// file session over it.
func (w *fileWindow) dial(target dialTarget, pwd string) (*session.FileClient, string, error) {
	var raw net.Conn
	via := "局域网直连"
	if target.public != nil {
		ctx, cancel := context.WithTimeout(context.Background(), 90*time.Second)
		go func() {
			select {
			case <-w.stop:
				cancel()
			case <-ctx.Done():
			}
		}()
		pcfg := *target.public
		if pcfg.Mode == transport.ModeAuto && recentRelay(target.peer) {
			// The remote desktop session to this peer just had to use the
			// relay: P2P would only fail again after its full timeout.
			pcfg.Mode = transport.ModeRelay
			w.logf("文件传输：%s 刚才的远程画面走的是服务器中转，这次直接用中转，不再尝试 P2P", w.peer)
		}
		// Same progress text as a remote desktop tab ("正在尝试 P2P 穿透
		// （最多约 N 秒…）" and so on).
		pcfg.OnStage = func(text string) {
			w.ui(func() { w.setStatus(text) })
		}
		conn, err := transport.Dial(ctx, pcfg, w.app.logf)
		cancel()
		if err != nil {
			return nil, "", err
		}
		raw = conn
		noteRoute(target.peer, conn.Path())
		via = pathLabel(conn.Path())
	} else {
		conn, err := net.DialTimeout("tcp", target.label, 8*time.Second)
		if err != nil {
			return nil, "", fmt.Errorf("无法连接 %s: %w", target.label, err)
		}
		raw = conn
	}
	var self *session.FileClient
	c, err := session.DialFiles(raw, pwd, session.FileClientOptions{
		Logf:   w.app.logf,
		Viewer: w.app.viewerInfo(),
		OnWaitApproval: func() {
			w.ui(func() { w.setStatus("密码正确，等待对方点击接受（最多 30 秒）…") })
		},
		OnClose: func(err error) {
			w.ui(func() { w.onClosed(self, err) })
		},
	})
	if err != nil {
		return nil, "", err
	}
	self = c
	if w.closed.Load() {
		c.Close()
		return nil, "", errors.New("窗口已关闭")
	}
	return c, via, nil
}

// endLive updates the recent list when the connection ends (UI thread).
func (w *fileWindow) endLive() {
	if peer := w.livePeer; peer != "" {
		w.livePeer = ""
		w.app.noteDisconnected(peer)
	}
}

func (w *fileWindow) onClosed(c *session.FileClient, err error) {
	if c == nil || !w.client.CompareAndSwap(c, nil) {
		return
	}
	w.logf("文件传输：与 %s 的连接已断开：%v", w.peer, err)
	w.endLive()
	w.setStatus("连接已断开：" + err.Error())
	w.reconnBtn.SetVisible(true)
	w.remote.setButtons(false)
	w.app.reportClient("文件传输已断开 · "+w.peer, colorErr)
}

// ---------------------------------------------------------------- panes

type filePane struct {
	w      *fileWindow
	remote bool
	sep    string
	path   string
	gen    int

	box      *walk.GroupBox
	pathEdit *walk.LineEdit
	btns     []*walk.PushButton
	tv       *walk.TableView
	model    *entryModel
}

func (w *fileWindow) newPane(parent walk.Container, remote bool) *filePane {
	p := &filePane{w: w, remote: remote, sep: session.PathSep}
	p.box, _ = walk.NewGroupBox(parent)
	if remote {
		_ = p.box.SetTitle("远程（" + w.peer + "）")
	} else {
		_ = p.box.SetTitle("本机")
	}
	l := walk.NewVBoxLayout()
	_ = l.SetMargins(walk.Margins{HNear: 8, VNear: 6, HFar: 8, VFar: 8})
	_ = l.SetSpacing(6)
	_ = p.box.SetLayout(l)

	row1, _ := walk.NewComposite(p.box)
	r1 := walk.NewHBoxLayout()
	_ = r1.SetMargins(walk.Margins{})
	_ = r1.SetSpacing(6)
	_ = row1.SetLayout(r1)
	p.pathEdit, _ = walk.NewLineEdit(row1)
	p.pathEdit.SetCueBanner("输入路径后按回车；留空为磁盘列表")
	p.pathEdit.KeyDown().Attach(func(key walk.Key) {
		if key == walk.KeyReturn {
			p.navigate(strings.TrimSpace(p.pathEdit.Text()))
		}
	})
	_ = r1.SetStretchFactor(p.pathEdit, 1)

	row2, _ := walk.NewComposite(p.box)
	r2 := walk.NewHBoxLayout()
	_ = r2.SetMargins(walk.Margins{})
	_ = r2.SetSpacing(6)
	_ = row2.SetLayout(r2)
	mk := func(text, tip string, f func()) {
		b, _ := walk.NewPushButton(row2)
		b.SetText(text)
		b.SetToolTipText(tip)
		b.Clicked().Attach(f)
		p.btns = append(p.btns, b)
	}
	mk("上级", "回到上一级文件夹", func() { p.navigate(session.ParentPath(p.path, p.sep)) })
	mk("刷新", "重新读取当前文件夹", p.refresh)
	mk("新建文件夹", "在当前文件夹里新建文件夹", p.mkdir)
	mk("删除", "删除选中的文件或文件夹（文件夹连同内容）", p.deleteSelected)
	mk("重命名", "重命名选中的一项", p.renameSelected)
	_, _ = walk.NewHSpacer(row2)

	p.tv, _ = walk.NewTableView(p.box)
	_ = p.tv.SetMultiSelection(true)
	for _, c := range []struct {
		title string
		width int
		right bool
	}{{"名称", 200, false}, {"大小", 74, true}, {"类型", 72, false}, {"修改时间", 124, false}} {
		col := walk.NewTableViewColumn()
		_ = col.SetTitle(c.title)
		_ = col.SetWidth(c.width)
		if c.right {
			_ = col.SetAlignment(walk.AlignFar)
		}
		_ = p.tv.Columns().Add(col)
	}
	p.model = &entryModel{}
	_ = p.tv.SetModel(p.model)
	p.tv.ItemActivated().Attach(func() {
		i := p.tv.CurrentIndex()
		if i < 0 || i >= len(p.model.rows) {
			return
		}
		e := p.model.rows[i]
		if e.Dir {
			p.navigate(session.JoinPath(p.path, e.Name, p.sep))
		}
	})
	_ = l.SetStretchFactor(p.tv, 1)
	return p
}

func (p *filePane) setButtons(enabled bool) {
	for _, b := range p.btns {
		b.SetEnabled(enabled)
	}
	p.pathEdit.SetEnabled(enabled)
}

func (p *filePane) list(path string) ([]session.FileEntry, error) {
	if !p.remote {
		return session.ListDir(path)
	}
	c := p.w.client.Load()
	if c == nil {
		return nil, errors.New("未连接")
	}
	return c.List(path)
}

// navigate lists path in the background and shows it.
func (p *filePane) navigate(path string) {
	p.gen++
	gen := p.gen
	go func() {
		es, err := p.list(path)
		p.w.ui(func() {
			if gen != p.gen {
				return
			}
			if err != nil {
				p.w.setStatusErr(p.side() + "：打开 " + displayPath(path) + " 失败：" + err.Error())
				p.pathEdit.SetText(p.path)
				return
			}
			p.path = path
			p.pathEdit.SetText(path)
			p.model.rows = es
			p.model.PublishRowsReset()
			_ = p.tv.Invalidate()
		})
	}()
}

func displayPath(p string) string {
	if p == "" {
		return "磁盘列表"
	}
	return p
}

func (p *filePane) side() string {
	if p.remote {
		return "远程"
	}
	return "本机"
}

func (p *filePane) refresh() { p.navigate(p.path) }

func (p *filePane) selected() []session.FileEntry {
	var out []session.FileEntry
	for _, i := range p.tv.SelectedIndexes() {
		if i >= 0 && i < len(p.model.rows) {
			out = append(out, p.model.rows[i])
		}
	}
	return out
}

func (p *filePane) mkdir() {
	if p.path == "" {
		p.w.setStatusErr("请先进入一个磁盘或文件夹")
		return
	}
	name, ok := p.w.input("新建文件夹", "文件夹名称：", "新建文件夹")
	if !ok || name == "" {
		return
	}
	if strings.ContainsAny(name, `\/:*?"<>|`) {
		p.w.setStatusErr("名称不能包含 \\ / : * ? \" < > |")
		return
	}
	target := session.JoinPath(p.path, name, p.sep)
	p.run("新建文件夹 "+name, func() error {
		if p.remote {
			c := p.w.client.Load()
			if c == nil {
				return errors.New("未连接")
			}
			return c.Mkdir(target)
		}
		return os.Mkdir(target, 0o755)
	})
}

func (p *filePane) deleteSelected() {
	sel := p.selected()
	if len(sel) == 0 || p.path == "" {
		return
	}
	what := "「" + sel[0].Name + "」"
	if len(sel) > 1 {
		what = fmt.Sprintf("选中的 %d 项", len(sel))
	}
	if !p.w.confirm("删除", fmt.Sprintf("确定删除%s%s吗？\n文件夹会连同其中的内容一起删除，无法恢复。", p.side(), what)) {
		return
	}
	dir := p.path
	p.run("删除", func() error {
		var firstErr error
		for _, e := range sel {
			full := session.JoinPath(dir, e.Name, p.sep)
			var err error
			if p.remote {
				c := p.w.client.Load()
				if c == nil {
					return errors.New("未连接")
				}
				err = c.Delete(full)
			} else {
				err = os.RemoveAll(full)
			}
			if err != nil && firstErr == nil {
				firstErr = fmt.Errorf("%s：%s", e.Name, errText(err))
			}
		}
		return firstErr
	})
}

func (p *filePane) renameSelected() {
	sel := p.selected()
	if len(sel) != 1 || p.path == "" {
		p.w.setStatusErr("请选中一项再重命名")
		return
	}
	old := sel[0].Name
	name, ok := p.w.input("重命名", "新名称：", old)
	if !ok || name == "" || name == old {
		return
	}
	if strings.ContainsAny(name, `\/:*?"<>|`) {
		p.w.setStatusErr("名称不能包含 \\ / : * ? \" < > |")
		return
	}
	from := session.JoinPath(p.path, old, p.sep)
	to := session.JoinPath(p.path, name, p.sep)
	p.run("重命名 "+old, func() error {
		if p.remote {
			c := p.w.client.Load()
			if c == nil {
				return errors.New("未连接")
			}
			return c.Rename(from, to)
		}
		if _, err := os.Lstat(to); err == nil && !strings.EqualFold(from, to) {
			return errors.New("已存在同名文件或文件夹")
		}
		return os.Rename(from, to)
	})
}

// run performs a file operation in the background, reports a failure in
// the status bar and refreshes the pane.
func (p *filePane) run(what string, f func() error) {
	go func() {
		err := f()
		p.w.ui(func() {
			if err != nil {
				p.w.setStatusErr(p.side() + "：" + what + " 失败：" + errText(err))
				p.w.logf("文件传输：%s%s 失败：%v", p.side(), what, err)
			}
			p.refresh()
		})
	}()
}

func errText(err error) string {
	var pe *fs.PathError
	var le *os.LinkError
	if errors.As(err, &pe) || errors.As(err, &le) {
		return session.FileErrText(err)
	}
	return err.Error()
}

func (w *fileWindow) setStatusErr(text string) {
	base := "未连接"
	if w.client.Load() != nil {
		base = fmt.Sprintf("已连接 %s · %s", w.peer, w.via)
	}
	w.setStatus(base + " | " + text)
}

// entryModel backs a pane's list.
type entryModel struct {
	walk.TableModelBase
	rows []session.FileEntry
}

func (m *entryModel) RowCount() int { return len(m.rows) }

func (m *entryModel) Value(row, col int) interface{} {
	if row < 0 || row >= len(m.rows) {
		return ""
	}
	e := m.rows[row]
	switch col {
	case 0:
		return e.Name
	case 1:
		if e.Dir {
			return ""
		}
		return session.FormatSize(e.Size)
	case 2:
		switch {
		case e.Drive:
			return "磁盘"
		case e.Dir:
			return "文件夹"
		}
		if ext := strings.TrimPrefix(filepath.Ext(e.Name), "."); ext != "" && len(ext) <= 8 {
			return strings.ToUpper(ext) + " 文件"
		}
		return "文件"
	case 3:
		if e.MTime == 0 {
			return ""
		}
		return time.Unix(0, e.MTime).Format("2006-01-02 15:04")
	}
	return ""
}

// ---------------------------------------------------------------- queue

type jobState int

const (
	jobQueued jobState = iota
	jobRunning
	jobDone
	jobFailed
	jobCancelled
	jobSkipped
)

type xferJob struct {
	upload   bool
	name     string
	local    string // full local path (source or destination)
	remote   string // full remote path
	dir      bool
	size     int64 // total bytes, -1 until known
	mtime    int64 // remote file mtime (downloads of a single file)
	state    jobState
	status   string
	cancel   context.CancelFunc
	conflict string // "" ask; or a remembered choice for this job

	done      atomic.Int64 // bytes finished, resumed bytes included
	lastBytes int64
	lastAt    time.Time
	speed     float64
}

type queueModel struct {
	walk.TableModelBase
	jobs []*xferJob
}

func (m *queueModel) RowCount() int { return len(m.jobs) }

func (m *queueModel) Value(row, col int) interface{} {
	if row < 0 || row >= len(m.jobs) {
		return ""
	}
	j := m.jobs[row]
	switch col {
	case 0:
		if j.dir {
			return j.name + "（文件夹）"
		}
		return j.name
	case 1:
		if j.upload {
			return "← 上传"
		}
		return "下载 →"
	case 2:
		if j.size < 0 {
			return "…"
		}
		return session.FormatSize(j.size)
	case 3:
		if j.size <= 0 {
			if j.state == jobDone {
				return "100%"
			}
			return ""
		}
		pct := float64(j.done.Load()) * 100 / float64(j.size)
		if pct > 100 {
			pct = 100
		}
		return fmt.Sprintf("%.0f%%", pct)
	case 4:
		if j.state != jobRunning || j.speed <= 0 {
			return ""
		}
		return session.FormatSize(int64(j.speed)) + "/s"
	case 5:
		return j.status
	}
	return ""
}

// resetQueue republishes the queue. walk sets the new item count without
// invalidating rows that stay, so repaint the list explicitly.
func (w *fileWindow) resetQueue() {
	w.queue.PublishRowsReset()
	if w.queueTV != nil {
		_ = w.queueTV.Invalidate()
	}
}

func (w *fileWindow) kick() {
	select {
	case w.wake <- struct{}{}:
	default:
	}
}

func (w *fileWindow) addJob(j *xferJob) {
	j.state = jobQueued
	j.status = "等待中"
	w.jobsMu.Lock()
	w.queue.jobs = append(w.queue.jobs, j)
	w.jobsMu.Unlock()
	w.resetQueue()
	w.kick()
}

func (w *fileWindow) uploadSelected() {
	sel := w.local.selected()
	if len(sel) == 0 {
		w.setStatusErr("请先在右边选中要上传的文件或文件夹")
		return
	}
	var paths []string
	for _, e := range sel {
		if e.Drive {
			w.setStatusErr("不能上传整个磁盘，请进入磁盘后选择文件夹")
			return
		}
		paths = append(paths, session.JoinPath(w.local.path, e.Name, session.PathSep))
	}
	w.uploadPaths(paths)
}

func (w *fileWindow) uploadPaths(paths []string) {
	if w.client.Load() == nil {
		w.setStatusErr("未连接，无法上传")
		return
	}
	if w.remote.path == "" {
		w.setStatusErr("请先在左边打开一个远程文件夹作为目标")
		return
	}
	for _, p := range paths {
		st, err := os.Stat(p)
		if err != nil {
			w.setStatusErr("无法读取 " + p + "：" + session.FileErrText(err))
			continue
		}
		name := filepath.Base(p)
		j := &xferJob{upload: true, name: name, local: p, dir: st.IsDir(), size: -1,
			remote: session.JoinPath(w.remote.path, name, w.remote.sep)}
		if !j.dir {
			j.size = st.Size()
		}
		w.addJob(j)
	}
}

func (w *fileWindow) downloadSelected() {
	sel := w.remote.selected()
	if len(sel) == 0 {
		w.setStatusErr("请先在左边选中要下载的文件或文件夹")
		return
	}
	if w.local.path == "" {
		w.setStatusErr("请先在右边打开一个本机文件夹作为目标")
		return
	}
	if w.client.Load() == nil {
		w.setStatusErr("未连接，无法下载")
		return
	}
	for _, e := range sel {
		if e.Drive {
			w.setStatusErr("不能下载整个磁盘，请进入磁盘后选择文件夹")
			return
		}
		j := &xferJob{upload: false, name: e.Name, dir: e.Dir, size: -1, mtime: e.MTime,
			remote: session.JoinPath(w.remote.path, e.Name, w.remote.sep),
			local:  filepath.Join(w.local.path, e.Name)}
		if !e.Dir {
			j.size = e.Size
		}
		w.addJob(j)
	}
}

func (w *fileWindow) selectedJobs() []*xferJob {
	var out []*xferJob
	for _, i := range w.queueTV.SelectedIndexes() {
		if i >= 0 && i < len(w.queue.jobs) {
			out = append(out, w.queue.jobs[i])
		}
	}
	return out
}

func (w *fileWindow) cancelSelected() {
	sel := w.selectedJobs()
	if len(sel) == 0 {
		for _, j := range w.queue.jobs {
			if j.state == jobRunning {
				sel = append(sel, j)
			}
		}
	}
	w.jobsMu.Lock()
	for _, j := range sel {
		switch j.state {
		case jobQueued:
			j.state = jobCancelled
			j.status = "已取消"
		case jobRunning:
			j.status = "正在取消…"
			if j.cancel != nil {
				j.cancel()
			}
		}
	}
	w.jobsMu.Unlock()
	w.resetQueue()
}

func (w *fileWindow) retrySelected() {
	n := 0
	w.jobsMu.Lock()
	for _, j := range w.selectedJobs() {
		if j.state == jobFailed || j.state == jobCancelled {
			j.state = jobQueued
			j.status = "等待中（将续传）"
			j.speed = 0
			n++
		}
	}
	w.jobsMu.Unlock()
	if n == 0 {
		w.setStatusErr("请选中失败或已取消的传输再重试")
		return
	}
	w.resetQueue()
	if w.client.Load() == nil {
		w.connect()
	}
	w.kick()
}

func (w *fileWindow) clearFinished() {
	w.jobsMu.Lock()
	kept := w.queue.jobs[:0]
	for _, j := range w.queue.jobs {
		if j.state == jobQueued || j.state == jobRunning || j.state == jobFailed {
			kept = append(kept, j)
		}
	}
	w.queue.jobs = kept
	w.jobsMu.Unlock()
	w.resetQueue()
}

// ticker refreshes progress and speed of the running transfer twice a
// second.
func (w *fileWindow) ticker() {
	t := time.NewTicker(500 * time.Millisecond)
	defer t.Stop()
	for {
		select {
		case <-w.stop:
			return
		case <-t.C:
			w.ui(func() {
				now := time.Now()
				changed := false
				for i, j := range w.queue.jobs {
					if j.state != jobRunning {
						continue
					}
					cur := j.done.Load()
					if !j.lastAt.IsZero() {
						if d := now.Sub(j.lastAt).Seconds(); d > 0 {
							inst := float64(cur-j.lastBytes) / d
							if inst < 0 {
								inst = 0
							}
							if j.speed == 0 {
								j.speed = inst
							} else {
								j.speed = j.speed*0.6 + inst*0.4
							}
						}
					}
					j.lastBytes, j.lastAt = cur, now
					w.queue.PublishRowChanged(i)
					changed = true
				}
				if changed {
					_ = w.queueTV.Invalidate()
				}
			})
		}
	}
}

// worker runs queued transfers one after another.
func (w *fileWindow) worker() {
	for {
		select {
		case <-w.stop:
			return
		case <-w.wake:
		}
		for {
			j, ctx := w.nextJob()
			if j == nil {
				break
			}
			err := w.runJob(ctx, j)
			w.finishJob(j, err)
		}
	}
}

func (w *fileWindow) nextJob() (*xferJob, context.Context) {
	if w.closed.Load() || w.client.Load() == nil {
		return nil, nil
	}
	w.jobsMu.Lock()
	defer w.jobsMu.Unlock()
	for _, j := range w.queue.jobs {
		if j.state == jobQueued {
			ctx, cancel := context.WithCancel(context.Background())
			j.state = jobRunning
			j.status = "正在传输"
			j.cancel = cancel
			j.lastAt = time.Time{}
			j.speed = 0
			w.ui(func() { w.resetQueue() })
			return j, ctx
		}
	}
	return nil, nil
}

func (w *fileWindow) setJobStatus(j *xferJob, text string) {
	w.ui(func() {
		w.jobsMu.Lock()
		if j.state == jobRunning {
			j.status = text
		}
		w.jobsMu.Unlock()
		for i, x := range w.queue.jobs {
			if x == j {
				w.queue.PublishRowChanged(i)
			}
		}
		_ = w.queueTV.Invalidate()
	})
}

var errSkipped = errors.New("已跳过")

func (w *fileWindow) finishJob(j *xferJob, err error) {
	w.ui(func() {
		w.jobsMu.Lock()
		if j.cancel != nil {
			j.cancel()
			j.cancel = nil
		}
		j.speed = 0
		switch {
		case err == nil:
			j.state = jobDone
			if !strings.HasPrefix(j.status, "完成") {
				j.status = "完成"
			}
			j.done.Store(maxInt64(j.size, 0))
		case errors.Is(err, errSkipped):
			j.state = jobSkipped
			j.status = "已跳过（目标已存在）"
		case session.IsCancelled(err) || errors.Is(err, context.Canceled):
			j.state = jobCancelled
			j.status = "已取消（已传部分保留，可重试续传）"
		default:
			j.state = jobFailed
			j.status = "失败：" + errText(err)
		}
		w.jobsMu.Unlock()
		w.resetQueue()
		dir := "下载"
		if j.upload {
			dir = "上传"
		}
		if err == nil {
			w.logf("文件传输：%s %s 完成（%s）", dir, j.name, session.FormatSize(maxInt64(j.size, 0)))
			if j.upload {
				w.remote.refresh()
			} else {
				w.local.refresh()
			}
		} else {
			w.logf("文件传输：%s %s：%v", dir, j.name, err)
		}
	})
}

func maxInt64(a, b int64) int64 {
	if a > b {
		return a
	}
	return b
}

func (w *fileWindow) runJob(ctx context.Context, j *xferJob) error {
	c := w.client.Load()
	if c == nil {
		return errors.New("未连接")
	}
	sep := c.Hello().Sep
	if j.upload {
		if !j.dir {
			return w.uploadFile(ctx, c, j, j.local, j.remote, 0)
		}
		return w.uploadDir(ctx, c, j, sep)
	}
	if !j.dir {
		return w.downloadFile(ctx, c, j, j.remote, j.size, j.mtime, j.local, 0)
	}
	return w.downloadDir(ctx, c, j, sep)
}

// resolveConflict asks what to do with an existing destination, unless the
// user chose "always" earlier in this job.
func (w *fileWindow) resolveConflict(j *xferJob, name string, ce *session.ConflictError, srcSize, srcMTime int64) string {
	if j.conflict != "" {
		if j.conflict == session.ConflictResume && !ce.CanResume {
			return session.ConflictOverwrite
		}
		return j.conflict
	}
	res := make(chan conflictChoice, 1)
	if Headless {
		w.askConflict(name, ce, srcSize, srcMTime, res)
	} else {
		w.ui(func() {
			res <- conflictDialog(w.win, w.app, name, ce, srcSize, srcMTime)
		})
	}
	var ch conflictChoice
	select {
	case ch = <-res:
	case <-w.stop:
		return "cancel"
	}
	if ch.all && ch.mode != "cancel" {
		j.conflict = ch.mode
	}
	return ch.mode
}

func (w *fileWindow) uploadFile(ctx context.Context, c *session.FileClient, j *xferJob, local, remote string, base int64) error {
	mode := j.conflict
	if mode == "skip" {
		mode = session.ConflictAsk
	}
	for attempt := 0; attempt < 3; attempt++ {
		err := c.Upload(ctx, local, remote, mode, func(n int64) { j.done.Store(base + n) })
		var ce *session.ConflictError
		if !errors.As(err, &ce) {
			return err
		}
		st, serr := os.Stat(local)
		if serr != nil {
			return serr
		}
		switch choice := w.resolveConflict(j, filepath.Base(local), ce, st.Size(), st.ModTime().UnixNano()); choice {
		case "skip":
			return errSkipped
		case "cancel", "":
			return context.Canceled
		default:
			mode = choice
		}
	}
	return errors.New("目标冲突未解决")
}

func (w *fileWindow) downloadFile(ctx context.Context, c *session.FileClient, j *xferJob, remote string, size, mtime int64, local string, base int64) error {
	mode := j.conflict
	if mode == "skip" {
		mode = session.ConflictAsk
	}
	for attempt := 0; attempt < 3; attempt++ {
		err := c.Download(ctx, remote, size, mtime, local, mode, func(n int64) { j.done.Store(base + n) })
		var ce *session.ConflictError
		if !errors.As(err, &ce) {
			return err
		}
		switch choice := w.resolveConflict(j, filepath.Base(local), ce, size, mtime); choice {
		case "skip":
			return errSkipped
		case "cancel", "":
			return context.Canceled
		default:
			mode = choice
		}
	}
	return errors.New("目标冲突未解决")
}

type localItem struct {
	rel  []string
	dir  bool
	size int64
}

func (w *fileWindow) uploadDir(ctx context.Context, c *session.FileClient, j *xferJob, sep string) error {
	var items []localItem
	var total int64
	err := filepath.WalkDir(j.local, func(path string, d fs.DirEntry, err error) error {
		if err != nil {
			if path == j.local {
				return err
			}
			return nil
		}
		if path == j.local || strings.HasSuffix(path, ".mxpyrd.part") || strings.HasSuffix(path, ".mxpyrd.meta") {
			return nil
		}
		rel, rerr := filepath.Rel(j.local, path)
		if rerr != nil {
			return nil
		}
		it := localItem{rel: strings.Split(rel, string(filepath.Separator)), dir: d.IsDir()}
		if !it.dir {
			if info, ierr := d.Info(); ierr == nil {
				it.size = info.Size()
			}
			total += it.size
		}
		items = append(items, it)
		return nil
	})
	if err != nil {
		return fmt.Errorf("读取本机文件夹失败：%s", session.FileErrText(err))
	}
	w.ui(func() { j.size = total })
	if err := c.Mkdir(j.remote); err != nil {
		return err
	}
	files := 0
	for _, it := range items {
		if !it.dir {
			files++
		}
	}
	var base int64
	n, failed, skipped := 0, 0, 0
	for _, it := range items {
		if ctx.Err() != nil {
			return context.Canceled
		}
		remote := j.remote + sep + strings.Join(it.rel, sep)
		if it.dir {
			if err := c.Mkdir(remote); err != nil {
				failed++
				w.logf("文件传输：远程新建 %s 失败：%v", remote, err)
			}
			continue
		}
		n++
		w.setJobStatus(j, fmt.Sprintf("第 %d/%d 个：%s", n, files, it.rel[len(it.rel)-1]))
		local := filepath.Join(append([]string{j.local}, it.rel...)...)
		err := w.uploadFile(ctx, c, j, local, remote, base)
		base += it.size
		j.done.Store(base)
		switch {
		case err == nil:
		case errors.Is(err, errSkipped):
			skipped++
		case session.IsCancelled(err) || errors.Is(err, context.Canceled):
			return context.Canceled
		default:
			if c != w.client.Load() {
				return err // connection lost
			}
			failed++
			w.logf("文件传输：上传 %s 失败：%v", local, err)
		}
	}
	return folderResult(j, w, files, failed, skipped)
}

func folderResult(j *xferJob, w *fileWindow, files, failed, skipped int) error {
	if failed > 0 {
		return fmt.Errorf("%d 个文件中有 %d 个失败（详见日志）", files, failed)
	}
	text := fmt.Sprintf("完成（%d 个文件）", files)
	if skipped > 0 {
		text = fmt.Sprintf("完成（%d 个文件，跳过 %d 个）", files, skipped)
	}
	w.ui(func() { j.status = text })
	return nil
}

func (w *fileWindow) downloadDir(ctx context.Context, c *session.FileClient, j *xferJob, sep string) error {
	w.setJobStatus(j, "正在读取远程文件夹…")
	entries, err := c.Walk(j.remote)
	if err != nil {
		return err
	}
	var total int64
	files := 0
	for _, e := range entries {
		if !e.Dir {
			total += e.Size
			files++
		}
	}
	w.ui(func() { j.size = total })
	if err := os.MkdirAll(j.local, 0o755); err != nil {
		return fmt.Errorf("创建本机文件夹失败：%s", session.FileErrText(err))
	}
	var base int64
	n, failed, skipped := 0, 0, 0
	for _, e := range entries {
		if ctx.Err() != nil {
			return context.Canceled
		}
		parts := session.SplitRel(e.Name, sep)
		if len(parts) == 0 {
			continue
		}
		local := filepath.Join(append([]string{j.local}, parts...)...)
		if e.Dir {
			if err := os.MkdirAll(local, 0o755); err != nil {
				failed++
				w.logf("文件传输：本机新建 %s 失败：%v", local, err)
			}
			continue
		}
		n++
		w.setJobStatus(j, fmt.Sprintf("第 %d/%d 个：%s", n, files, parts[len(parts)-1]))
		remote := j.remote + sep + strings.Join(parts, sep)
		err := w.downloadFile(ctx, c, j, remote, e.Size, e.MTime, local, base)
		base += e.Size
		j.done.Store(base)
		switch {
		case err == nil:
		case errors.Is(err, errSkipped):
			skipped++
		case session.IsCancelled(err) || errors.Is(err, context.Canceled):
			return context.Canceled
		default:
			if c != w.client.Load() {
				return err
			}
			failed++
			w.logf("文件传输：下载 %s 失败：%v", remote, err)
		}
	}
	return folderResult(j, w, files, failed, skipped)
}

// ---------------------------------------------------------------- dialogs

type conflictChoice struct {
	mode string // overwrite / resume / skip / cancel
	all  bool
}

// conflictDialog asks 覆盖 / 续传 / 跳过 for an existing destination file.
func conflictDialog(owner walk.Form, app *App, name string, ce *session.ConflictError, srcSize, srcMTime int64) conflictChoice {
	choice := conflictChoice{mode: "cancel"}
	dlg, err := walk.NewDialog(owner)
	if err != nil {
		return choice
	}
	defer dlg.Dispose()
	if icon, ierr := walk.NewIconFromResourceId(2); ierr == nil {
		_ = dlg.SetIcon(icon)
	}
	_ = dlg.SetTitle("目标已存在")
	_ = dlg.SetSize(walk.Size{Width: 520, Height: 260})
	l := walk.NewVBoxLayout()
	_ = l.SetMargins(walk.Margins{HNear: 14, VNear: 12, HFar: 14, VFar: 12})
	_ = l.SetSpacing(8)
	_ = dlg.SetLayout(l)
	msg, _ := walk.NewLabel(dlg)
	ts := func(ns int64) string { return time.Unix(0, ns).Format("2006-01-02 15:04:05") }
	msg.SetText(fmt.Sprintf("「%s」已存在。\n现有文件：%s，修改于 %s\n要传的文件：%s，修改于 %s",
		name, session.FormatSize(ce.Size), ts(ce.MTime), session.FormatSize(srcSize), ts(srcMTime)))
	all, _ := walk.NewCheckBox(dlg)
	all.SetText("本次传输中的其他冲突都这样处理")
	_, _ = walk.NewVSpacer(dlg)
	btns, _ := walk.NewComposite(dlg)
	bl := walk.NewHBoxLayout()
	_ = bl.SetMargins(walk.Margins{})
	_ = btns.SetLayout(bl)
	_, _ = walk.NewHSpacer(btns)
	add := func(text, mode string, enabled bool) *walk.PushButton {
		b, _ := walk.NewPushButton(btns)
		b.SetText(text)
		b.SetEnabled(enabled)
		b.Clicked().Attach(func() {
			choice = conflictChoice{mode: mode, all: all.Checked()}
			dlg.Accept()
		})
		return b
	}
	ow := add("覆盖", session.ConflictOverwrite, true)
	rs := add("续传", session.ConflictResume, ce.CanResume)
	if !ce.CanResume {
		rs.SetToolTipText("现有文件不比要传的文件小，不能续传")
	} else {
		rs.SetToolTipText("把现有文件当作没传完的部分，从它的末尾继续")
	}
	add("跳过", "skip", true)
	cancel := add("取消传输", "cancel", true)
	_ = dlg.SetDefaultButton(ow)
	_ = dlg.SetCancelButton(cancel)
	if app != nil && app.theme.modern {
		applyFontTree(dlg, app.bodyFont)
	}
	dlg.Run()
	return choice
}

// inputBox asks for one line of text.
func inputBox(owner walk.Form, app *App, title, prompt, initial string) (string, bool) {
	dlg, err := walk.NewDialog(owner)
	if err != nil {
		return "", false
	}
	defer dlg.Dispose()
	if icon, ierr := walk.NewIconFromResourceId(2); ierr == nil {
		_ = dlg.SetIcon(icon)
	}
	_ = dlg.SetTitle(title)
	_ = dlg.SetSize(walk.Size{Width: 420, Height: 170})
	l := walk.NewVBoxLayout()
	_ = l.SetMargins(walk.Margins{HNear: 14, VNear: 12, HFar: 14, VFar: 12})
	_ = l.SetSpacing(8)
	_ = dlg.SetLayout(l)
	lab, _ := walk.NewLabel(dlg)
	lab.SetText(prompt)
	edit, _ := walk.NewLineEdit(dlg)
	edit.SetText(initial)
	edit.SetMaxLength(255)
	btns, _ := walk.NewComposite(dlg)
	bl := walk.NewHBoxLayout()
	_ = bl.SetMargins(walk.Margins{})
	_ = btns.SetLayout(bl)
	_, _ = walk.NewHSpacer(btns)
	ok, _ := walk.NewPushButton(btns)
	ok.SetText("确定")
	cancel, _ := walk.NewPushButton(btns)
	cancel.SetText("取消")
	_ = dlg.SetDefaultButton(ok)
	_ = dlg.SetCancelButton(cancel)
	result := ""
	accepted := false
	ok.Clicked().Attach(func() {
		result = strings.TrimSpace(edit.Text())
		accepted = true
		dlg.Accept()
	})
	cancel.Clicked().Attach(func() { dlg.Cancel() })
	if app != nil && app.theme.modern {
		applyFontTree(dlg, app.bodyFont)
	}
	edit.SetFocus()
	edit.SetTextSelection(0, -1)
	dlg.Run()
	return result, accepted
}

// input asks for one line of text; the Wails page gives the answer ahead
// (preset).
func (w *fileWindow) input(title, prompt, initial string) (string, bool) {
	if w.preset != nil {
		v := *w.preset
		w.preset = nil
		return v, true
	}
	if Headless {
		return "", false
	}
	return inputBox(w.win, w.app, title, prompt, initial)
}

// confirm asks a yes/no question; the Wails page asks it itself first.
func (w *fileWindow) confirm(title, text string) bool {
	if w.confirmed {
		w.confirmed = false
		return true
	}
	if Headless {
		return false
	}
	return walk.MsgBox(w.win, title, text, walk.MsgBoxYesNo|walk.MsgBoxIconWarning) == walk.DlgCmdYes
}
