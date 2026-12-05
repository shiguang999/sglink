//go:build windows

package platform

import (
	"os"
	"sync"
	"sync/atomic"
	"syscall"
	"unsafe"

	"github.com/lxn/win"

	"mxpyrd/internal/session"
)

// Screen state for the viewer (v1.19.1): why no picture is coming.
//
//   - Locked: a normal user process cannot open the input desktop while the
//     lock screen / UAC secure desktop (Winlogon) is up, and every GDI and
//     DXGI read fails. Only the SYSTEM service agent (desktop following) can
//     show it, exactly like UU Remote / RustDesk with their services.
//   - Display off: the console display state comes from the power manager
//     (GUID_CONSOLE_DISPLAY_STATE, Windows 8+). While it is off, Desktop
//     Duplication usually produces no frames at all, so the capturer falls
//     back to GDI and the host tries to switch the display back on.

var (
	modPowrprof                          = syscall.NewLazyDLL("powrprof.dll")
	procPowerSettingRegisterNotification = modPowrprof.NewProc("PowerSettingRegisterNotification")
	procSetThreadExecutionState          = modKernel32.NewProc("SetThreadExecutionState")
)

const (
	desktopReadObjects   = 0x0001
	desktopSwitchDesktop = 0x0100

	deviceNotifyCallback  = 2
	pbtPowerSettingChange = 0x8013

	esSystemRequired  = 0x00000001
	esDisplayRequired = 0x00000002
)

// GUID_CONSOLE_DISPLAY_STATE {6FE69556-704A-47A0-8F24-C28D936FDA47}
var guidConsoleDisplayState = syscall.GUID{
	Data1: 0x6FE69556, Data2: 0x704A, Data3: 0x47A0,
	Data4: [8]byte{0x8F, 0x24, 0xC2, 0x8D, 0x93, 0x6F, 0xDA, 0x47},
}

// Console display state: -1 unknown (Windows 7, wine, registration failed),
// 0 off, 1 on, 2 dimmed.
var (
	displayState    atomic.Int32
	displayOnce     sync.Once
	displayCallback uintptr
	displayHandle   uintptr
	// displayStateOverride lets tests and the wine screenshots force a state.
	displayStateOverride atomic.Int32
)

func init() {
	displayState.Store(-1)
	displayStateOverride.Store(-1)
	// Test switch for reproducing the cases under wine, where there is no
	// lock screen and no display power state: "locked" makes this process
	// behave like a user process on the Winlogon desktop (GDI fails),
	// "off" reports the display as switched off.
	switch os.Getenv("MXPYRD_FAKE_SCREEN") {
	case "locked":
		fakeLocked.Store(true)
	case "off":
		displayStateOverride.Store(0)
	}
}

type deviceNotifySubscribeParameters struct {
	callback uintptr
	context  uintptr
}

// powerSettingProc is the single DEVICE_NOTIFY_CALLBACK_ROUTINE. It is created
// once (syscall.NewCallback never frees callbacks).
func powerSettingProc(context, typ, setting uintptr) uintptr {
	if typ != pbtPowerSettingChange || setting == 0 {
		return 0
	}
	// POWERBROADCAST_SETTING { GUID PowerSetting; DWORD DataLength; UCHAR Data[] }
	type pbs struct {
		guid syscall.GUID
		n    uint32
		data uint32
	}
	p := (*pbs)(uintptrToPointer(setting))
	if p.guid == guidConsoleDisplayState && p.n >= 4 {
		displayState.Store(int32(p.data))
	}
	return 0
}

// watchDisplayState subscribes to console display changes once per process.
// The power manager delivers the current state right away.
func watchDisplayState() {
	displayOnce.Do(func() {
		if procPowerSettingRegisterNotification.Find() != nil {
			return
		}
		displayCallback = syscall.NewCallback(powerSettingProc)
		params := &deviceNotifySubscribeParameters{callback: displayCallback}
		keepParams = params
		r, _, _ := procPowerSettingRegisterNotification.Call(
			uintptr(unsafe.Pointer(&guidConsoleDisplayState)),
			deviceNotifyCallback,
			uintptr(unsafe.Pointer(params)),
			uintptr(unsafe.Pointer(&displayHandle)))
		if r != 0 {
			displayHandle = 0
		}
	})
}

// keepParams keeps the subscription parameters reachable for the lifetime of
// the registration.
var keepParams *deviceNotifySubscribeParameters

// DisplayState reports the console display state: 0 off, 1 on, 2 dimmed,
// -1 unknown.
func DisplayState() int {
	if v := displayStateOverride.Load(); v >= 0 {
		return int(v)
	}
	return int(displayState.Load())
}

// SetDisplayStateOverride forces DisplayState (-1 clears). For tests and the
// MXPYRD_FAKE_SCREEN environment switch used by wine screenshots.
func SetDisplayStateOverride(v int) { displayStateOverride.Store(int32(v)) }

// fakeLocked forces the locked answer (tests / wine screenshots).
var fakeLocked atomic.Bool

// SetFakeLocked forces ScreenState to report the secure desktop.
func SetFakeLocked(on bool) { fakeLocked.Store(on) }

// secureDesktopActive reports whether the input desktop is not the normal
// one, as seen from this process. A user process cannot open the Winlogon
// desktop at all, so a failed OpenInputDesktop means the same.
func secureDesktopActive() bool {
	if fakeLocked.Load() {
		return true
	}
	h, _, _ := procOpenInputDesktop.Call(0, 0, desktopReadObjects|desktopSwitchDesktop)
	if h == 0 {
		return true
	}
	defer procCloseDesktop.Call(h)
	name := desktopName(h)
	return name == "Winlogon"
}

// screenStateFor combines the inputs; split out for tests.
func screenStateFor(follow, secure bool, display int, monitors int) session.ScreenState {
	if !follow && secure {
		return session.ScreenLocked
	}
	if display == 0 || monitors == 0 {
		return session.ScreenDisplayOff
	}
	return session.ScreenNormal
}

// ScreenState implements session.ScreenStateProvider.
func (c *Capturer) ScreenState() session.ScreenState {
	follow := followDesktop.Load()
	secure := false
	if !follow {
		secure = secureDesktopActive()
	}
	monitors := -1
	if int(win.GetSystemMetrics(win.SM_CMONITORS)) == 0 {
		monitors = 0
	}
	return screenStateFor(follow, secure, DisplayState(), monitors)
}

// WakeDisplay implements session.DisplayWaker: it resets the display idle
// timer and injects a zero-length mouse move, which is what makes Windows
// switch a display in power saving back on. Nothing moves on screen.
func (c *Capturer) WakeDisplay() {
	do := func() {
		procSetThreadExecutionState.Call(esDisplayRequired | esSystemRequired)
		in := win.MOUSE_INPUT{Type: win.INPUT_MOUSE}
		in.Mi.DwFlags = win.MOUSEEVENTF_MOVE
		win.SendInput(1, unsafe.Pointer(&in), int32(unsafe.Sizeof(in)))
	}
	if thr := c.thr; thr != nil {
		thr.do(do)
		return
	}
	do()
}
