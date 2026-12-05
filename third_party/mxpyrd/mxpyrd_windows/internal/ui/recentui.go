//go:build windows

package ui

import (
	"time"

	"github.com/lxn/walk"
)

// recentModel feeds the 最近连接 table.
type recentModel struct {
	walk.TableModelBase
	items []recentEntry
	now   time.Time
	live  map[string]bool // peers with an open session or file window
}

func (m *recentModel) RowCount() int { return len(m.items) }

func (m *recentModel) Value(row, col int) interface{} {
	if row < 0 || row >= len(m.items) {
		return ""
	}
	e := m.items[row]
	switch col {
	case 0:
		return e.display()
	case 1:
		return e.Name
	case 2:
		if m.live[e.Peer] {
			return "连接中"
		}
		return ago(e.Last, m.now)
	case 3:
		if e.Pwd != "" {
			return "已记住"
		}
		return ""
	}
	return ""
}

// recentListHeight is the fixed height of the 最近连接 box: about five rows.
const recentListHeight = 168

// buildRecentCard adds the 最近连接 list under the two cards.
func (a *App) buildRecentCard(parent walk.Container) (*walk.GroupBox, error) {
	gb, err := walk.NewGroupBox(parent)
	if err != nil {
		return nil, err
	}
	_ = gb.SetTitle("最近连接（单击填入，双击连接，右键改备注 / 删除）")
	l := walk.NewVBoxLayout()
	_ = l.SetMargins(walk.Margins{HNear: 10, VNear: 6, HFar: 10, VFar: 8})
	_ = gb.SetLayout(l)
	_ = gb.SetMinMaxSize(walk.Size{Height: recentListHeight}, walk.Size{Height: recentListHeight})

	tv, err := walk.NewTableView(gb)
	if err != nil {
		return nil, err
	}
	a.recentTV = tv
	tv.SetAlternatingRowBG(true)
	tv.SetColumnsOrderable(false)
	for _, c := range []struct {
		title string
		width int
	}{{"ID / IP", 150}, {"备注", 220}, {"上次连接", 140}, {"密码", 70}} {
		col := walk.NewTableViewColumn()
		_ = col.SetTitle(c.title)
		_ = col.SetWidth(c.width)
		_ = tv.Columns().Add(col)
	}
	_ = tv.SetLastColumnStretched(true)
	a.recentModel = &recentModel{}
	_ = tv.SetModel(a.recentModel)

	tv.CurrentIndexChanged().Attach(func() {
		if a.recentRefreshing {
			return
		}
		if e, ok := a.selectedRecent(); ok {
			a.fillFromRecent(e)
		}
	})
	tv.ItemActivated().Attach(func() {
		if e, ok := a.selectedRecent(); ok {
			a.fillFromRecent(e)
			a.connectRemote()
		}
	})

	menu, err := walk.NewMenu()
	if err == nil {
		add := func(text string, fn func(e recentEntry)) {
			act := walk.NewAction()
			_ = act.SetText(text)
			act.Triggered().Attach(func() {
				if e, ok := a.selectedRecent(); ok {
					fn(e)
				}
			})
			_ = menu.Actions().Add(act)
		}
		add("连接", func(e recentEntry) { a.fillFromRecent(e); a.connectRemote() })
		add("文件传输", func(e recentEntry) { a.fillFromRecent(e); a.connectFiles() })
		_ = menu.Actions().Add(walk.NewSeparatorAction())
		add("修改备注…", a.editRecentName)
		add("忘记密码", func(e recentEntry) {
			_ = a.recents.forgetPassword(e.Peer)
			a.refreshRecent()
			a.logf("已忘记 %s 的密码", e.display())
		})
		add("删除", func(e recentEntry) {
			_ = a.recents.remove(e.Peer)
			a.refreshRecent()
			a.logf("已从最近连接删除 %s", e.display())
		})
		tv.SetContextMenu(menu)
	}
	a.refreshRecent()
	return gb, nil
}

func (a *App) selectedRecent() (recentEntry, bool) {
	if a.recentTV == nil || a.recentModel == nil {
		return recentEntry{}, false
	}
	i := a.recentTV.CurrentIndex()
	if i < 0 || i >= len(a.recentModel.items) {
		return recentEntry{}, false
	}
	return a.recentModel.items[i], true
}

// refreshRecent reloads the table from the store, keeping the selected peer
// selected. When the peers are the same as before (the 30 s tick, activating
// the main window) only the rows whose text changed are redrawn: resetting
// the whole list every tick made it flicker (v1.23.1).
func (a *App) refreshRecent() {
	if a.recentTV == nil || a.recents == nil {
		return
	}
	a.recentRefreshing = true
	defer func() { a.recentRefreshing = false }()
	m := a.recentModel
	items := a.recents.list()
	now := time.Now()
	live := a.livePeers()

	if samePeers(m.items, items) {
		old := &recentModel{items: m.items, now: m.now, live: m.live}
		m.items, m.now, m.live = items, now, live
		for i := range items {
			for c := 0; c < 4; c++ {
				if old.Value(i, c) != m.Value(i, c) {
					m.PublishRowChanged(i)
					break
				}
			}
		}
		return
	}

	selected := ""
	if e, ok := a.selectedRecent(); ok {
		selected = e.Peer
	}
	m.items, m.now, m.live = items, now, live
	m.PublishRowsReset()
	idx := -1
	for i, e := range m.items {
		if selected != "" && e.Peer == selected {
			idx = i
			break
		}
	}
	_ = a.recentTV.SetCurrentIndex(idx)
	// The list view keeps painting rows it drew before; repaint them all.
	a.recentTV.Invalidate()
}

// samePeers reports whether a and b list the same peers in the same order.
func samePeers(a, b []recentEntry) bool {
	if len(a) != len(b) {
		return false
	}
	for i := range a {
		if a[i].Peer != b[i].Peer {
			return false
		}
	}
	return true
}

// tickRecent keeps 「上次连接」 current (v1.20): before, the times were
// computed only when the list was reloaded (connect, rename, delete), so
// 「刚刚」 stayed 「刚刚」 for hours. Runs every 30 s and when the main window
// is activated; rereads recent.json when another instance changed it.
func (a *App) tickRecent() {
	if a.recentTV == nil || a.recents == nil {
		return
	}
	a.recents.reloadIfChanged()
	a.refreshRecent()
}

// recentTickEvery is how often the 「上次连接」 column is redrawn.
const recentTickEvery = 30 * time.Second

func (a *App) startRecentTimer() {
	if a.recentTV == nil || a.recentTickStop != nil {
		return
	}
	stop := make(chan struct{})
	a.recentTickStop = stop
	go func() {
		t := time.NewTicker(recentTickEvery)
		defer t.Stop()
		for {
			select {
			case <-stop:
				return
			case <-t.C:
				a.mw.Synchronize(func() {
					if a.recentTickStop == stop {
						a.tickRecent()
					}
				})
			}
		}
	}()
	a.mw.Activating().Attach(func() { a.tickRecent() })
}

func (a *App) stopRecentTimer() {
	if a.recentTickStop != nil {
		close(a.recentTickStop)
		a.recentTickStop = nil
	}
}

// livePeers lists the peers of the open desktop sessions and file windows.
func (a *App) livePeers() map[string]bool {
	live := map[string]bool{}
	if a.sessions != nil {
		for _, t := range a.sessions.pages {
			if t.livePeer != "" {
				live[t.livePeer] = true
			}
		}
	}
	for w := range a.fileWins {
		if w.livePeer != "" {
			live[w.livePeer] = true
		}
	}
	return live
}

// noteDisconnected moves a peer's 「上次连接」 to the moment its session
// ended (UI thread).
func (a *App) noteDisconnected(peer string) {
	if a.recents == nil || peer == "" {
		return
	}
	if err := a.recents.touchLast(peer, time.Now()); err != nil {
		a.logf("保存最近连接失败：%v", err)
	}
	a.refreshRecent()
}

// fillFromRecent puts a remembered peer (and its password, when stored)
// into the connect fields.
func (a *App) fillFromRecent(e recentEntry) {
	a.peerPasting = true
	_ = a.peerEdit.SetText(e.display())
	a.peerLastLen = len(a.peerEdit.Text())
	a.peerPasting = false
	if pwd, ok := a.recents.password(e.Peer); ok {
		_ = a.peerPwdEdit.SetText(pwd)
		a.rememberPwd.SetChecked(true)
	} else {
		_ = a.peerPwdEdit.SetText("")
		a.rememberPwd.SetChecked(false)
	}
	label := e.display()
	if e.Name != "" {
		label = e.Name + "（" + label + "）"
	}
	a.setClientStatus("已选择 "+label, colorIdle)
}

// noteConnected records a successful connection in the recent list (UI
// thread).
func (a *App) noteConnected(t dialTarget, password string) {
	if a.recents == nil || t.peer == "" {
		return
	}
	if err := a.recents.touch(t.peer, password, t.remember); err != nil {
		a.logf("保存最近连接失败：%v", err)
	}
	a.refreshRecent()
}

// editRecentName asks for a note for a peer.
func (a *App) editRecentName(e recentEntry) {
	dlg, err := walk.NewDialog(a.mw)
	if err != nil {
		return
	}
	_ = dlg.SetTitle("修改备注")
	_ = dlg.SetSize(walk.Size{Width: 380, Height: 150})
	if a.bodyFont != nil {
		dlg.SetFont(a.bodyFont)
	}
	l := walk.NewVBoxLayout()
	_ = l.SetMargins(walk.Margins{HNear: 14, VNear: 12, HFar: 14, VFar: 12})
	_ = l.SetSpacing(8)
	_ = dlg.SetLayout(l)
	a.mutedLabel(dlg, "给 "+e.display()+" 起个好认的名字（留空清除）：")
	edit, _ := walk.NewLineEdit(dlg)
	edit.SetMaxLength(40)
	_ = edit.SetText(e.Name)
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
	ok.Clicked().Attach(func() { dlg.Accept() })
	cancel.Clicked().Attach(func() { dlg.Cancel() })
	if a.theme.modern {
		applyFontTree(dlg, a.bodyFont)
	}
	edit.SetFocus()
	edit.SetTextSelection(0, -1)
	if dlg.Run() == walk.DlgCmdOK {
		_ = a.recents.rename(e.Peer, edit.Text())
		a.refreshRecent()
	}
}
