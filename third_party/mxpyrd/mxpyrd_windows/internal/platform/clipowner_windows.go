//go:build windows

package platform

import (
	"runtime"
	"sync"
	"syscall"
	"unsafe"

	"github.com/lxn/win"
)

// The clipboard must be opened with a real window as owner. With
// OpenClipboard(0), EmptyClipboard leaves the clipboard without an owner and
// the following SetClipboardData fails, so a sync from the peer used to wipe
// the local clipboard and write nothing. A hidden message-only window on its
// own thread (which pumps messages, so WM_DESTROYCLIPBOARD sent by other
// programs never blocks) serves as the owner.
var (
	clipOwnerOnce sync.Once
	clipOwnerHwnd win.HWND
)

func clipboardOwner() win.HWND {
	clipOwnerOnce.Do(func() {
		ready := make(chan win.HWND, 1)
		go func() {
			runtime.LockOSThread()
			className, _ := syscall.UTF16PtrFromString("MxpyRDClipboardOwner")
			inst := win.GetModuleHandle(nil)
			wc := win.WNDCLASSEX{
				LpfnWndProc:   syscall.NewCallback(func(h win.HWND, m uint32, w, l uintptr) uintptr { return win.DefWindowProc(h, m, w, l) }),
				HInstance:     inst,
				LpszClassName: className,
			}
			wc.CbSize = uint32(unsafe.Sizeof(wc))
			win.RegisterClassEx(&wc)
			h := win.CreateWindowEx(0, className, className, 0, 0, 0, 0, 0, win.HWND_MESSAGE, 0, inst, nil)
			ready <- h
			if h == 0 {
				return
			}
			var msg win.MSG
			for win.GetMessage(&msg, 0, 0, 0) > 0 {
				win.TranslateMessage(&msg)
				win.DispatchMessage(&msg)
			}
		}()
		clipOwnerHwnd = <-ready
	})
	return clipOwnerHwnd
}
