package ui

import (
	"os"
	"sync"
	"syscall"
	"unsafe"

	"github.com/lxn/win"
)

// The corner panel must never keep the keyboard focus: the remote user (or
// the local one) is working in another window. It is shown without
// activation and is WS_EX_NOACTIVATE, yet on some machines it still came to
// the front again and again while the remote user clicked into other
// windows (v1.23). Whatever activates it, the panel now hands the
// activation straight back to the window that had it.

var (
	modComctl32           = syscall.NewLazyDLL("comctl32.dll")
	procSetWindowSubclass = modComctl32.NewProc("SetWindowSubclass")
	procDefSubclassProc   = modComctl32.NewProc("DefSubclassProc")

	noActOnce sync.Once
	noActCB   uintptr
	noActLog  func(string)
	noActMu   sync.Mutex
	noActSeen = map[win.HWND]bool{}
)

func noActivateProc(hwnd win.HWND, msg uint32, wParam, lParam, id, ref uintptr) uintptr {
	switch msg {
	case win.WM_ACTIVATE:
		if win.LOWORD(uint32(wParam)) == win.WA_ACTIVE {
			// Activated by code, not by a click on the panel: hand it back.
			// Clicks (WA_CLICKACTIVE) keep the normal behaviour so the
			// caption buttons light up and work.
			// Only hand it back to another program's window. Within this
			// process (the main window) handing back made the two windows
			// take the focus from each other and the main window flickered
			// (v1.23.1).
			prev := win.HWND(lParam)
			if prev == 0 || prev == hwnd || !isWindow(prev) || sameProcess(prev) {
				break
			}
			win.SetForegroundWindow(prev)
			noActMu.Lock()
			first := !noActSeen[hwnd]
			noActSeen[hwnd] = true
			logf := noActLog
			noActMu.Unlock()
			if first && logf != nil {
				logf("连接浮窗被激活了一次，已把焦点还给原来的窗口")
			}
			return 0
		}
	case win.WM_DESTROY:
		noActMu.Lock()
		delete(noActSeen, hwnd)
		noActMu.Unlock()
	}
	r, _, _ := procDefSubclassProc.Call(uintptr(hwnd), uintptr(msg), wParam, lParam)
	return r
}

// keepUnfocused subclasses the panel window (UI thread).
func keepUnfocused(hwnd win.HWND, logf func(string)) {
	noActOnce.Do(func() { noActCB = syscall.NewCallback(noActivateProc) })
	noActMu.Lock()
	noActLog = logf
	noActMu.Unlock()
	procSetWindowSubclass.Call(uintptr(hwnd), noActCB, 0x4C52, 0)
}

var procIsWindow = syscall.NewLazyDLL("user32.dll").NewProc("IsWindow")

func isWindow(h win.HWND) bool {
	r, _, _ := procIsWindow.Call(uintptr(h))
	return r != 0
}

var (
	procGetWindowThreadProcessId = syscall.NewLazyDLL("user32.dll").NewProc("GetWindowThreadProcessId")
	procEnumChildWindows         = syscall.NewLazyDLL("user32.dll").NewProc("EnumChildWindows")
	stripCB                      uintptr
	stripOnce                    sync.Once
)

// sameProcess reports whether h belongs to this process.
func sameProcess(h win.HWND) bool {
	var pid uint32
	procGetWindowThreadProcessId.Call(uintptr(h), uintptr(unsafe.Pointer(&pid)))
	return pid == uint32(os.Getpid())
}

// stripTabStops removes WS_TABSTOP from every control of the panel. walk
// focuses a form's first tab stop after each layout while the form is not
// active, and the per-second duration label relays the panel out every
// second, so the panel took the focus every second (v1.23.1).
func stripTabStops(hwnd win.HWND) {
	stripOnce.Do(func() {
		stripCB = syscall.NewCallback(func(h win.HWND, _ uintptr) uintptr {
			st := win.GetWindowLong(h, win.GWL_STYLE)
			if st&win.WS_TABSTOP != 0 {
				win.SetWindowLong(h, win.GWL_STYLE, st&^win.WS_TABSTOP)
			}
			return 1
		})
	})
	procEnumChildWindows.Call(uintptr(hwnd), stripCB, 0)
}
