//go:build windows

package ui

import (
	"unsafe"

	"github.com/lxn/walk"
	"github.com/lxn/win"
)

// centerOnScreen moves a window to the middle of the work area (screen minus
// taskbar) of the monitor it is on. Call before Show so it never appears at
// the default top-left position first.
func centerOnScreen(w *walk.MainWindow) {
	if w == nil {
		return
	}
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
	aw, ah := wa.Right-wa.Left, wa.Bottom-wa.Top
	if ww > aw {
		ww = aw
	}
	if wh > ah {
		wh = ah
	}
	x := wa.Left + (aw-ww)/2
	y := wa.Top + (ah-wh)/2
	win.SetWindowPos(hwnd, 0, x, y, ww, wh, win.SWP_NOZORDER|win.SWP_NOACTIVATE)
}
