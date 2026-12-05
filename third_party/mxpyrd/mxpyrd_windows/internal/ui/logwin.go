//go:build windows

package ui

import (
	"mxpyrd/internal/platform"
	"strings"

	"github.com/lxn/walk"
	"github.com/lxn/win"
)

// openLogWindow shows the run log in its own window, filled with the lines
// logged so far. The main window no longer carries the log.
func (a *App) openLogWindow() {
	if Headless && OpenLogHook != nil {
		go OpenLogHook()
		return
	}
	if a.logWin != nil && !a.logWin.IsDisposed() {
		win.ShowWindow(a.logWin.Handle(), win.SW_RESTORE)
		_ = a.logWin.BringToTop()
		return
	}
	mw, err := walk.NewMainWindow()
	if err != nil {
		return
	}
	_ = mw.SetTitle("运行日志")
	_ = mw.SetSize(walk.Size{Width: 820, Height: 520})
	if icon, err := walk.NewIconFromResourceId(2); err == nil {
		_ = mw.SetIcon(icon)
	}
	mw.ToolBar().SetVisible(false)
	mw.StatusBar().SetVisible(false)
	if a.bodyFont != nil {
		mw.SetFont(a.bodyFont)
	}
	layout := walk.NewVBoxLayout()
	_ = layout.SetMargins(walk.Margins{HNear: 8, VNear: 8, HFar: 8, VFar: 8})
	_ = layout.SetSpacing(6)
	_ = mw.SetLayout(layout)

	// Create the edit with its scroll styles: adding WS_VSCROLL after
	// creation leaves the control half-initialised (lines not painted until
	// clicked).
	box, err := walk.NewTextEditWithStyle(mw, win.WS_VSCROLL|win.ES_AUTOVSCROLL)
	if err != nil {
		mw.Dispose()
		return
	}
	_ = box.SetReadOnly(true)
	if st := win.GetWindowLong(box.Handle(), win.GWL_STYLE); st&win.WS_TABSTOP != 0 {
		win.SetWindowLong(box.Handle(), win.GWL_STYLE, st&^win.WS_TABSTOP)
	}
	box.SetCompactHeight(false)
	_ = layout.SetStretchFactor(box, 1)

	bar, _ := walk.NewComposite(mw)
	barLayout := walk.NewHBoxLayout()
	_ = barLayout.SetMargins(walk.Margins{})
	_ = bar.SetLayout(barLayout)
	openDir, _ := walk.NewPushButton(bar)
	openDir.SetText("打开日志目录")
	openDir.Clicked().Attach(func() {
		if dir, err := logDir(); err == nil {
			_ = openPath(dir)
		}
	})
	copyAll, _ := walk.NewPushButton(bar)
	copyAll.SetText("复制全部")
	copyAll.Clicked().Attach(func() {
		_ = platform.NewClipboard().SetText(box.Text())
	})
	_, _ = walk.NewHSpacer(bar)
	if a.logPath != "" {
		a.mutedLabel(bar, a.logPath)
	}

	a.logMu.Lock()
	text := strings.Join(a.logLines, "\r\n")
	a.logMu.Unlock()
	if text != "" {
		text += "\r\n"
	}
	_ = box.SetText(text)

	a.logWin = mw
	a.logBox = box
	mw.Closing().Attach(func(canceled *bool, reason walk.CloseReason) {
		a.logWin = nil
		a.logBox = nil
	})
	// v1.19.1: the log opened completely blue. walk gives a new window's
	// first tab stop the focus and then selects all of its text
	// (ContainerBase.focusFirstCandidateDescendant, 1 ms later via
	// Synchronize), and the read-only log was that first tab stop. Take it
	// out of the tab order so the focus lands on 「打开日志目录」; clicking
	// into the log, selecting and Ctrl+A / 复制全部 work as before. As a
	// second guard, put the caret at the end after any focus change that
	// left the whole text selected (a click or drag selection by the user
	// is left alone).
	box.FocusedChanged().Attach(func() {
		if !box.Focused() {
			return
		}
		mw.Synchronize(func() {
			if !box.IsDisposed() && allSelected(box) {
				caretToEnd(box)
			}
		})
	})
	centerOnScreen(mw)
	mw.Show()
	caretToEnd(box)
	a.scrollLogBottom()
	// The focus is set while the window activates; check once more after
	// that has settled.
	mw.Synchronize(func() {
		if !box.IsDisposed() && allSelected(box) {
			caretToEnd(box)
			a.scrollLogBottom()
		}
	})
}

// allSelected reports whether the whole (non-empty) text is selected.
func allSelected(box *walk.TextEdit) bool {
	n := box.TextLength()
	start, end := box.TextSelection()
	return n > 0 && start == 0 && end >= n
}

// caretToEnd collapses the selection to a caret after the last character.
func caretToEnd(box *walk.TextEdit) {
	n := box.TextLength()
	box.SetTextSelection(n, n)
}

func (a *App) closeLogWindow() {
	if a.logWin != nil && !a.logWin.IsDisposed() {
		w := a.logWin
		a.logWin = nil
		a.logBox = nil
		_ = w.Close()
	}
}

// appendLog adds one line to the open log window, if any.
func (a *App) appendLog(line string) {
	if a.logBox == nil || a.logBox.IsDisposed() {
		return
	}
	a.logBox.AppendText(line + "\r\n")
	if a.logBox.TextLength() > 200000 {
		_ = a.logBox.SetText(line + "\r\n")
	}
	a.scrollLogBottom()
}

func (a *App) scrollLogBottom() {
	if a.logBox == nil {
		return
	}
	// AppendText restores the previous selection, and EM_SCROLLCARET does
	// nothing for a read-only edit without focus, so scroll explicitly and
	// force the repaint older comctl versions skip.
	if allSelected(a.logBox) {
		caretToEnd(a.logBox)
	}
	hwnd := a.logBox.Handle()
	win.SendMessage(hwnd, win.WM_VSCROLL, win.SB_BOTTOM, 0)
	win.InvalidateRect(hwnd, nil, true)
	win.UpdateWindow(hwnd)
}
