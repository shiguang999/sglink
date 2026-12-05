//go:build windows

package ui

import (
	"fmt"
	"strings"
	"time"

	"github.com/lxn/walk"
	"github.com/lxn/win"

	"mxpyrd/internal/session"
)

// Hooks the Wails front end sets so the file transfer window, the connect
// prompt and the corner panel open as its own pages (the walk windows stay
// hidden and keep all the logic).
var (
	OpenFileHook   func(id int, peer string)
	FileClosedHook func(id int)
	ApproveHook    func()
	PanelHook      func(open bool)
)

// uiConflict is a 目标已存在 question waiting for the page.
type uiConflict struct {
	Seq       int    `json:"seq"`
	Name      string `json:"name"`
	Text      string `json:"text"`
	CanResume bool   `json:"canResume"`
	res       chan<- conflictChoice
}

var conflictSeq int

func (w *fileWindow) askConflict(name string, ce *session.ConflictError, srcSize, srcMTime int64, res chan conflictChoice) {
	ts := func(ns int64) string { return time.Unix(0, ns).Format("2006-01-02 15:04:05") }
	w.ui(func() {
		conflictSeq++
		w.conflict = &uiConflict{
			Seq: conflictSeq, Name: name, CanResume: ce.CanResume, res: res,
			Text: fmt.Sprintf("现有文件：%s，修改于 %s\n要传的文件：%s，修改于 %s",
				session.FormatSize(ce.Size), ts(ce.MTime), session.FormatSize(srcSize), ts(srcMTime)),
		}
	})
}

// UIFileRow is one file or folder of a pane.
type UIFileRow struct {
	Name  string `json:"name"`
	Size  string `json:"size"`
	Type  string `json:"type"`
	MTime string `json:"mtime"`
	Dir   bool   `json:"dir"`
	Drive bool   `json:"drive"`
}

// UIFilePane is one side (远程 or 本机).
type UIFilePane struct {
	Title   string      `json:"title"`
	Path    string      `json:"path"`
	Enabled bool        `json:"enabled"`
	Gen     int         `json:"gen"`
	Rows    []UIFileRow `json:"rows"`
}

// UIJob is one row of the transfer queue.
type UIJob struct {
	Name     string `json:"name"`
	Upload   bool   `json:"upload"`
	Size     string `json:"size"`
	Progress string `json:"progress"`
	Pct      int    `json:"pct"`
	Speed    string `json:"speed"`
	Status   string `json:"status"`
	State    string `json:"state"`
}

// UIFileState is the whole file transfer window.
type UIFileState struct {
	Open      bool        `json:"open"`
	Peer      string      `json:"peer"`
	Status    string      `json:"status"`
	Connected bool        `json:"connected"`
	Reconnect bool        `json:"reconnect"`
	Remote    UIFilePane  `json:"remote"`
	Local     UIFilePane  `json:"local"`
	Jobs      []UIJob     `json:"jobs"`
	Conflict  *uiConflict `json:"conflict"`
}

func (a *App) fileWin(id int) *fileWindow {
	for w := range a.fileWins {
		if w.id == id {
			return w
		}
	}
	return nil
}

func paneState(p *filePane, title string) UIFilePane {
	ps := UIFilePane{Title: title, Path: p.path, Enabled: p.pathEdit.Enabled(), Gen: p.gen}
	for i := range p.model.rows {
		e := p.model.rows[i]
		ps.Rows = append(ps.Rows, UIFileRow{
			Name: e.Name, Dir: e.Dir || e.Drive, Drive: e.Drive,
			Size:  fmt.Sprint(p.model.Value(i, 1)),
			Type:  fmt.Sprint(p.model.Value(i, 2)),
			MTime: fmt.Sprint(p.model.Value(i, 3)),
		})
	}
	return ps
}

var jobStateNames = map[jobState]string{
	jobQueued: "queued", jobRunning: "running", jobDone: "done",
	jobFailed: "failed", jobCancelled: "cancelled", jobSkipped: "skipped",
}

// UIFileState reads a file transfer window.
func (a *App) UIFileState(id int) (UIFileState, error) {
	var st UIFileState
	err := a.call(3*time.Second, func() {
		w := a.fileWin(id)
		if w == nil {
			return
		}
		st.Open = true
		st.Peer = w.peer
		st.Status = w.statusText.Text()
		st.Connected = w.client.Load() != nil
		st.Reconnect = w.reconnBtn.Visible()
		st.Remote = paneState(w.remote, "远程（"+w.peer+"）")
		st.Local = paneState(w.local, "本机")
		w.jobsMu.Lock()
		for i, j := range w.queue.jobs {
			pct := 0
			if j.size > 0 {
				pct = int(j.done.Load() * 100 / j.size)
				if pct > 100 {
					pct = 100
				}
			} else if j.state == jobDone {
				pct = 100
			}
			st.Jobs = append(st.Jobs, UIJob{
				Name: fmt.Sprint(w.queue.Value(i, 0)), Upload: j.upload,
				Size: fmt.Sprint(w.queue.Value(i, 2)), Progress: fmt.Sprint(w.queue.Value(i, 3)), Pct: pct,
				Speed: fmt.Sprint(w.queue.Value(i, 4)), Status: j.status, State: jobStateNames[j.state],
			})
		}
		w.jobsMu.Unlock()
		st.Conflict = w.conflict
	})
	return st, err
}

func (w *fileWindow) pane(side string) *filePane {
	if side == "remote" {
		return w.remote
	}
	return w.local
}

// selectRows selects the named rows of a pane (what the old buttons read).
func selectRows(p *filePane, names []string) {
	want := map[string]bool{}
	for _, n := range names {
		want[n] = true
	}
	var idx []int
	for i, e := range p.model.rows {
		if want[e.Name] {
			idx = append(idx, i)
		}
	}
	_ = p.tv.SetSelectedIndexes(idx)
}

// UIFileAction runs one action of a file transfer window:
// nav (path), open (name), up, refresh, mkdir (name), delete (names),
// rename (names[0] → name), download (names), upload (names),
// drop (paths), cancel / retry (job indexes), clear, reconnect,
// conflict (mode, all).
func (a *App) UIFileAction(id int, action, side, name string, names []string, idx []int, all bool) {
	a.Do(func() {
		w := a.fileWin(id)
		if w == nil {
			return
		}
		p := w.pane(side)
		switch action {
		case "nav":
			p.navigate(strings.TrimSpace(name))
		case "open":
			for _, e := range p.model.rows {
				if e.Name == name && (e.Dir || e.Drive) {
					p.navigate(session.JoinPath(p.path, e.Name, p.sep))
					return
				}
			}
		case "up":
			p.navigate(session.ParentPath(p.path, p.sep))
		case "refresh":
			p.refresh()
		case "mkdir":
			v := name
			w.preset = &v
			p.mkdir()
			w.preset = nil
		case "delete":
			selectRows(p, names)
			w.confirmed = true
			p.deleteSelected()
			w.confirmed = false
		case "rename":
			selectRows(p, names)
			v := name
			w.preset = &v
			p.renameSelected()
			w.preset = nil
		case "download":
			selectRows(w.remote, names)
			w.downloadSelected()
		case "upload":
			selectRows(w.local, names)
			w.uploadSelected()
		case "drop":
			w.uploadPaths(names)
		case "cancel", "retry":
			_ = w.queueTV.SetSelectedIndexes(idx)
			if action == "cancel" {
				w.cancelSelected()
			} else {
				w.retrySelected()
			}
		case "clear":
			w.clearFinished()
		case "reconnect":
			w.connect()
		case "conflict":
			if c := w.conflict; c != nil {
				w.conflict = nil
				c.res <- conflictChoice{mode: name, all: all}
			}
		}
	})
}

// UIFileClose closes a file transfer window (the page was closed).
func (a *App) UIFileClose(id int) {
	a.Do(func() {
		if w := a.fileWin(id); w != nil {
			w.close()
		}
	})
}

// ---- connect prompt (每次连接需本机点击接受) ----

type approveUI struct {
	mw      *walk.MainWindow
	title   string
	who     string
	count   *walk.Label
	audioCB *walk.CheckBox
	accept  *walk.PushButton
	reject  *walk.PushButton
}

// UIApproveState is the connect prompt.
type UIApproveState struct {
	Open     bool   `json:"open"`
	Title    string `json:"title"`
	Who      string `json:"who"`
	Count    string `json:"count"`
	HasAudio bool   `json:"hasAudio"`
	Audio    bool   `json:"audio"`
}

// UIApproveState reads the waiting connect prompt.
func (a *App) UIApproveState() (UIApproveState, error) {
	var st UIApproveState
	err := a.call(3*time.Second, func() {
		u := a.approve
		if u == nil || u.mw.IsDisposed() {
			return
		}
		st = UIApproveState{Open: true, Title: u.title, Who: u.who, Count: u.count.Text()}
		if u.audioCB != nil {
			st.HasAudio = true
			st.Audio = u.audioCB.Checked()
		}
	})
	return st, err
}

func clickButton(b *walk.PushButton) {
	b.WndProc(b.Handle(), win.WM_COMMAND, uintptr(win.BN_CLICKED)<<16, 0)
}

// UIApprove answers the connect prompt.
func (a *App) UIApprove(accept, audio bool) {
	a.Do(func() {
		u := a.approve
		if u == nil || u.mw.IsDisposed() {
			return
		}
		if u.audioCB != nil {
			u.audioCB.SetChecked(audio)
		}
		if accept {
			clickButton(u.accept)
		} else {
			clickButton(u.reject)
		}
	})
}

// ---- corner panel while someone is connected ----

// UIPanelState is the corner panel.
type UIPanelState struct {
	Open        bool   `json:"open"`
	Who         string `json:"who"`
	Dur         string `json:"dur"`
	Alert       bool   `json:"alert"`
	ViewOnly    bool   `json:"viewOnly"`
	ViewOnlyCan bool   `json:"viewOnlyCan"`
	HasAudio    bool   `json:"hasAudio"`
	Audio       bool   `json:"audio"`
}

// UIPanelState reads the corner panel.
func (a *App) UIPanelState() (UIPanelState, error) {
	var st UIPanelState
	err := a.call(3*time.Second, func() {
		p := a.panel
		if p == nil || p.mw.IsDisposed() {
			return
		}
		st = UIPanelState{Open: true, Who: p.who.Text(), Dur: p.dur.Text(), Alert: p.dur.TextColor() == colorErr,
			ViewOnly: p.viewOnly.Checked(), ViewOnlyCan: p.viewOnly.Enabled()}
		if p.audio != nil {
			st.HasAudio = true
			st.Audio = p.audio.Checked()
		}
	})
	return st, err
}

// UIPanelAction: viewonly / audio (on) or kick.
func (a *App) UIPanelAction(action string, on bool) {
	a.Do(func() {
		p := a.panel
		if p == nil || p.mw.IsDisposed() {
			return
		}
		switch action {
		case "viewonly":
			if p.viewOnly.Enabled() {
				p.viewOnly.SetChecked(on)
			}
		case "audio":
			if p.audio != nil {
				p.audio.SetChecked(on)
			}
		case "kick":
			if p.kick != nil {
				clickButton(p.kick)
			}
		}
	})
}
