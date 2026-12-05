//go:build windows

// Package platform contains the Windows specific parts of the tool: screen
// capture through GDI, input injection through SendInput and a low level
// keyboard hook used by the viewer.
package platform

import (
	"syscall"
	"unsafe"

	"github.com/lxn/win"
)

// The DLLs are loaded through the standard library, which uses plain
// LoadLibraryW. NewLazySystemDLL from x/sys would require a Windows 7 update
// (KB2533623) for its safer search flags, which not every target machine has.
var (
	modUser32   = syscall.NewLazyDLL("user32.dll")
	modGdi32    = syscall.NewLazyDLL("gdi32.dll")
	modKernel32 = syscall.NewLazyDLL("kernel32.dll")

	procSetProcessDPIAware  = modUser32.NewProc("SetProcessDPIAware")
	procGetCursorInfo       = modUser32.NewProc("GetCursorInfo")
	procSetWindowsHookEx    = modUser32.NewProc("SetWindowsHookExW")
	procUnhookWindowsHookEx = modUser32.NewProc("UnhookWindowsHookEx")
	procCallNextHookEx      = modUser32.NewProc("CallNextHookEx")
	procPostThreadMessage   = modUser32.NewProc("PostThreadMessageW")
	procStretchDIBits       = modGdi32.NewProc("StretchDIBits")
	procPatBlt              = modGdi32.NewProc("PatBlt")
	procGlobalSize          = modKernel32.NewProc("GlobalSize")
	procEnumDisplayMonitors = modUser32.NewProc("EnumDisplayMonitors")
	procAppendMenu          = modUser32.NewProc("AppendMenuW")
)

func globalSize(h win.HGLOBAL) uintptr {
	if h == 0 {
		return 0
	}
	r, _, _ := procGlobalSize.Call(uintptr(h))
	return r
}

// FillBlack fills a rectangle of a device context with black. It is used to
// paint the letterbox background of the viewer's offscreen buffer.
func FillBlack(hdc win.HDC, x, y, w, h int) {
	if hdc == 0 || w <= 0 || h <= 0 {
		return
	}
	_, _, _ = procPatBlt.Call(
		uintptr(hdc),
		uintptr(int32(x)), uintptr(int32(y)),
		uintptr(int32(w)), uintptr(int32(h)),
		uintptr(win.BLACKNESS),
	)
}

// EnableDPIAwareness tells Windows that this process handles high DPI itself,
// so the captured frame matches the physical pixels of the screen and the
// window is not bitmap stretched by the system. Must be called before the
// first window is created. It is available since Windows Vista.
func EnableDPIAwareness() {
	_, _, _ = procSetProcessDPIAware.Call()
}

const cursorShowing = 0x00000001

// uintptrToPointer reinterprets a callback argument as a pointer. The value
// came from Windows (a pointer sized argument), so it is valid for the
// duration of the callback; the indirection keeps go vet happy about the
// uintptr conversion.
func uintptrToPointer(p uintptr) unsafe.Pointer {
	return *(*unsafe.Pointer)(unsafe.Pointer(&p))
}

// cursorInfo mirrors the Win32 CURSORINFO structure.
type cursorInfo struct {
	cbSize      uint32
	flags       uint32
	hCursor     win.HICON
	ptScreenPos win.POINT
}

// stretchDIBits wraps gdi32!StretchDIBits. The function has 13 parameters,
// which is why it is not part of the small lxn/win wrapper.
func stretchDIBits(hdc win.HDC, dstX, dstY, dstW, dstH, srcX, srcY, srcW, srcH int32, bits unsafe.Pointer, bmi *win.BITMAPINFO) int32 {
	r, _, e := procStretchDIBits.Call(
		uintptr(hdc),
		uintptr(dstX), uintptr(dstY), uintptr(dstW), uintptr(dstH),
		uintptr(srcX), uintptr(srcY), uintptr(srcW), uintptr(srcH),
		uintptr(bits),
		uintptr(unsafe.Pointer(bmi)),
		uintptr(win.DIB_RGB_COLORS),
		uintptr(win.SRCCOPY),
	)
	lastStretchErr = e
	return int32(r)
}

// lastStretchErr is GetLastError after the last StretchDIBits (UI thread),
// for the log when drawing fails on a machine.
var lastStretchErr error

func getCursorInfo(ci *cursorInfo) bool {
	ci.cbSize = uint32(unsafe.Sizeof(*ci))
	r, _, _ := procGetCursorInfo.Call(uintptr(unsafe.Pointer(ci)))
	return r != 0
}

func setWindowsHookEx(idHook int32, callback uintptr, hmod win.HINSTANCE, threadID uint32) uintptr {
	r, _, _ := procSetWindowsHookEx.Call(
		uintptr(idHook),
		callback,
		uintptr(hmod),
		uintptr(threadID),
	)
	return r
}

func unhookWindowsHookEx(hook uintptr) bool {
	r, _, _ := procUnhookWindowsHookEx.Call(hook)
	return r != 0
}

func callNextHookEx(hook uintptr, nCode int32, wParam, lParam uintptr) uintptr {
	r, _, _ := procCallNextHookEx.Call(hook, uintptr(nCode), wParam, lParam)
	return r
}

func postThreadMessage(threadID uint32, msg uint32, wParam, lParam uintptr) bool {
	r, _, _ := procPostThreadMessage.Call(uintptr(threadID), uintptr(msg), wParam, lParam)
	return r != 0
}

// kbdLLHookStruct mirrors the Win32 KBDLLHOOKSTRUCT structure.
type kbdLLHookStruct struct {
	vkCode      uint32
	scanCode    uint32
	flags       uint32
	time        uint32
	dwExtraInfo uintptr
}

const (
	whKeyboardLL  = 13
	hcAction      = 0
	llkhfExtended = 0x01
	llkhfInjected = 0x10

	wmKeyDown    = 0x0100
	wmKeyUp      = 0x0101
	wmSysKeyDown = 0x0104
	wmSysKeyUp   = 0x0105
	wmQuit       = 0x0012

	vkV = 0x56
)
