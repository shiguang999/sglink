//go:build windows

package platform

import (
	"errors"
	"fmt"
	"os"
	"runtime"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"syscall"
	"time"
	"unsafe"

	"github.com/lxn/win"

	"mxpyrd/internal/session"
)

// Privacy screen (v1.21, 隐私屏), the host side.
//
// One black, topmost, click-through window per monitor, marked with
// SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE): Windows 10 2004+ composes
// it on the physical monitors only and leaves it out of DXGI desktop
// duplication and GDI BitBlt, so the viewer keeps seeing the real desktop
// while the people next to the computer see 「正在被远程协助，屏幕已隐藏」.
// The windows are layered + WS_EX_TRANSPARENT, so the viewer's injected
// clicks reach the windows below, and never take focus.
//
// Local keyboard and mouse can be blocked with low-level hooks that drop
// every event not flagged as injected (the viewer's SendInput is), the way
// RustDesk does it; Ctrl+Alt+Del is never blocked by Windows.
//
// Safety: the windows live on their own thread and remove themselves when
// the host stops calling Alive for privacyAliveTimeout (hung host, viewer
// gone silent); they also die with the process. In the service agent
// (SYSTEM) the thread follows the input desktop, so the lock screen / UAC
// prompt get covered too.

var (
	procSetWindowDisplayAffinity   = modUser32.NewProc("SetWindowDisplayAffinity")
	procGetWindowDisplayAffinity   = modUser32.NewProc("GetWindowDisplayAffinity")
	procSetLayeredWindowAttributes = modUser32.NewProc("SetLayeredWindowAttributes")
	procFillRect                   = modUser32.NewProc("FillRect")
	procCreateSolidBrush           = modGdi32.NewProc("CreateSolidBrush")
	procRtlGetVersion              = syscall.NewLazyDLL("ntdll.dll").NewProc("RtlGetVersion")
)

const (
	wdaExcludeFromCapture = 0x11
	privacyMinBuild       = 19041 // Windows 10 version 2004

	wsExLayered     = 0x00080000
	wsExTransparent = 0x00000020
	wsExToolWindow  = 0x00000080
	wsExTopmost     = 0x00000008
	wsExNoActivate  = 0x08000000
	lwaAlpha        = 0x2

	whMouseLL      = 14
	llmhfInjected  = 0x1
	miWPSignature  = 0xFF515700 // pen / touch promoted to mouse
	miWPSignMask   = 0xFFFFFF00
	wmAppPrivacy   = 0x8000 + 0x51
	maNoActivate   = 3
	htTransparent  = ^uintptr(0) // -1
	privacyTick    = 500 * time.Millisecond
	markerSize     = 32
	privacyMessage = "正在被远程协助，屏幕已隐藏"
)

// privacyAliveTimeout: without Alive for this long the windows go away.
const privacyAliveTimeout = 5 * time.Second

// Marker colours (dark, barely visible on the black window).
var privacyMarkerColors = [2][3]byte{{0x14, 0x03, 0x22}, {0x03, 0x1a, 0x12}}

type osVersionInfo struct {
	size                          uint32
	major, minor, build, platform uint32
	csd                           [128]uint16
	spMajor, spMinor, suite       uint16
	productType, reserved         byte
}

// WindowsVersion returns major, minor and build number (RtlGetVersion is
// not affected by manifests or compatibility shims).
func WindowsVersion() (major, minor, build uint32) {
	var v osVersionInfo
	v.size = uint32(unsafe.Sizeof(v))
	if err := procRtlGetVersion.Find(); err != nil {
		return 0, 0, 0
	}
	procRtlGetVersion.Call(uintptr(unsafe.Pointer(&v)))
	return v.major, v.minor, v.build
}

// PrivacyScreen implements session.PrivacyScreen.
type PrivacyScreen struct {
	logf func(format string, args ...interface{})

	mu  sync.Mutex
	thr *privThread
}

// NewPrivacyScreen creates the (idle) privacy screen of a host.
func NewPrivacyScreen(logf func(format string, args ...interface{})) *PrivacyScreen {
	if logf == nil {
		logf = func(string, ...interface{}) {}
	}
	return &PrivacyScreen{logf: logf}
}

// privacyTestMode (MXPYRD_PRIVACY_TEST=1, wine / tests only) skips the
// version check and SetWindowDisplayAffinity, so the windows, hooks and
// heartbeat can be exercised where capture exclusion does not exist. The
// host's capture check then finds the window in the picture and turns it
// off, which is the expected result there.
func privacyTestMode() bool { return os.Getenv("MXPYRD_PRIVACY_TEST") == "1" }

// Supported: Windows 10 2004 (build 19041) or later. MXPYRD_PRIVACY_FORCE=1
// skips the version check (testing; the capture check still applies).
func (p *PrivacyScreen) Supported() (bool, string) {
	if os.Getenv("MXPYRD_PRIVACY_FORCE") == "1" || privacyTestMode() {
		return true, ""
	}
	major, minor, build := WindowsVersion()
	if major > 10 || (major == 10 && build >= privacyMinBuild) {
		return true, ""
	}
	return false, fmt.Sprintf("需要 Windows 10 2004（版本 19041）或更高版本，对方是 Windows %s（版本 %d）", windowsName(major, minor), build)
}

func windowsName(major, minor uint32) string {
	switch {
	case major == 6 && minor == 1:
		return "7"
	case major == 6 && minor == 2:
		return "8"
	case major == 6 && minor == 3:
		return "8.1"
	case major == 10:
		return "10"
	}
	return fmt.Sprintf("%d.%d", major, minor)
}

// CanBlockInput: low-level hooks are available everywhere.
func (p *PrivacyScreen) CanBlockInput() bool { return true }

// Enable shows the windows or changes the input blocking.
func (p *PrivacyScreen) Enable(block bool) error {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.thr != nil && !p.thr.dead.Load() {
		return p.thr.call(func() error { return p.thr.setBlock(block) })
	}
	if privacyTestMode() {
		p.logf("隐私屏：测试模式（MXPYRD_PRIVACY_TEST=1），不排除抓屏")
	}
	privExitReq.Store(false)
	t := &privThread{logf: p.logf, cmds: make(chan func(), 8), done: make(chan struct{})}
	t.lastAlive.Store(time.Now().UnixNano())
	ready := make(chan error, 1)
	go t.run(block, ready)
	if err := <-ready; err != nil {
		<-t.done
		return err
	}
	p.thr = t
	return nil
}

// Disable removes the windows and unblocks input.
func (p *PrivacyScreen) Disable() {
	p.mu.Lock()
	t := p.thr
	p.thr = nil
	p.mu.Unlock()
	if t != nil {
		t.stop()
	}
}

// Markers returns the marker squares of the windows on screen.
func (p *PrivacyScreen) Markers() []session.PrivacyMarker {
	p.mu.Lock()
	t := p.thr
	p.mu.Unlock()
	if t == nil {
		return nil
	}
	t.mu.Lock()
	defer t.mu.Unlock()
	return append([]session.PrivacyMarker(nil), t.markers...)
}

// Alive keeps the windows up; false when they are gone.
func (p *PrivacyScreen) Alive() bool {
	p.mu.Lock()
	t := p.thr
	p.mu.Unlock()
	if t == nil || t.dead.Load() {
		return false
	}
	t.lastAlive.Store(time.Now().UnixNano())
	return true
}

// ---- the window thread ----

type privThread struct {
	logf      func(format string, args ...interface{})
	tid       uint32
	cmds      chan func()
	done      chan struct{}
	stopOnce  sync.Once
	dead      atomic.Bool
	localExit atomic.Bool
	lastAlive atomic.Int64

	// Thread-only state.
	wins     []win.HWND
	monitors []session.Monitor
	desktop  string
	ownsDesk bool
	kbHook   uintptr
	msHook   uintptr
	block    bool

	mu      sync.Mutex
	markers []session.PrivacyMarker
}

var (
	privOnce      sync.Once
	privClass     *uint16
	privWndCB     uintptr
	privKbdCB     uintptr
	privMouseCB   uintptr
	privBlocking  atomic.Bool
	privBlockText atomic.Bool
)

func privInit() {
	privOnce.Do(func() {
		privClass, _ = syscall.UTF16PtrFromString("MxpyRDPrivacyScreen")
		privWndCB = syscall.NewCallback(privWndProc)
		privKbdCB = syscall.NewCallback(privKbdProc)
		privMouseCB = syscall.NewCallback(privMouseProc)
	})
}

func (t *privThread) run(block bool, ready chan<- error) {
	runtime.LockOSThread()
	// Never unlocked: the thread may sit on the Winlogon desktop.
	defer close(t.done)
	defer t.dead.Store(true)
	privInit()
	t.tid = win.GetCurrentThreadId()
	inst := win.GetModuleHandle(nil)
	wc := win.WNDCLASSEX{LpfnWndProc: privWndCB, HInstance: inst, LpszClassName: privClass,
		HCursor: win.LoadCursor(0, win.MAKEINTRESOURCE(win.IDC_ARROW))}
	wc.CbSize = uint32(unsafe.Sizeof(wc))
	win.RegisterClassEx(&wc) // fails harmlessly when already registered

	if DesktopFollowEnabled() {
		t.followDesktop()
	}
	if err := t.createWindows(); err != nil {
		t.destroyWindows()
		ready <- err
		return
	}
	if err := t.setBlock(block); err != nil {
		t.destroyWindows()
		ready <- err
		return
	}
	timer := win.SetTimer(0, 0, uint32(privacyTick/time.Millisecond), 0)
	ready <- nil

	defer func() {
		t.dead.Store(true) // Alive answers false from now on
		if timer != 0 {
			win.KillTimer(0, timer)
		}
		t.unhook()
		t.destroyWindows()
	}()
	var msg win.MSG
	for {
		r := win.GetMessage(&msg, 0, 0, 0)
		if r == 0 || r == -1 {
			return
		}
		switch {
		case msg.HWnd == 0 && msg.Message == wmAppPrivacy:
			if privExitReq.Swap(false) {
				t.localExit.Store(true)
				t.logf("隐私屏：本机用户按 %s 退出了隐私屏", p0(privExitText.Load()))
				return
			}
		drain:
			for {
				select {
				case f := <-t.cmds:
					f()
				default:
					break drain
				}
			}
			continue
		case msg.HWnd == 0 && msg.Message == win.WM_TIMER:
			if !t.tick() {
				return
			}
			continue
		}
		win.TranslateMessage(&msg)
		win.DispatchMessage(&msg)
	}
}

// call runs f on the window thread and waits for it.
func (t *privThread) call(f func() error) error {
	res := make(chan error, 1)
	select {
	case t.cmds <- func() { res <- f() }:
	case <-t.done:
		return errors.New("隐私屏已关闭")
	}
	postThreadMessage(t.tid, wmAppPrivacy, 0, 0)
	select {
	case err := <-res:
		return err
	case <-t.done:
		return errors.New("隐私屏已关闭")
	case <-time.After(3 * time.Second):
		return errors.New("隐私屏线程无响应")
	}
}

func (t *privThread) stop() {
	t.stopOnce.Do(func() {
		// Tear down while the thread still pumps messages (destroying
		// windows may need a round of messages), then end the loop.
		err := t.call(func() error {
			t.unhook()
			t.destroyWindows()
			win.PostQuitMessage(0)
			return nil
		})
		if err != nil {
			postThreadMessage(t.tid, wmQuit, 0, 0)
		}
		select {
		case <-t.done:
		case <-time.After(3 * time.Second):
			t.logf("隐私屏：关闭超时")
		}
	})
}

// tick: heartbeat, topmost, desktop and monitor changes. false ends the
// thread.
func (t *privThread) tick() bool {
	if time.Since(time.Unix(0, t.lastAlive.Load())) > privacyAliveTimeout {
		t.logf("隐私屏：%d 秒没有收到被控端心跳（程序无响应或控制端失去联系），已自动移除黑屏", int(privacyAliveTimeout/time.Second))
		return false
	}
	recreate := false
	if DesktopFollowEnabled() {
		if name := InputDesktopName(); name != "" && name != t.desktop {
			t.unhook()
			t.destroyWindows()
			t.followDesktop()
			recreate = true
		}
	}
	if !recreate && !sameMonitors(enumerateMonitorsGDI(), t.monitors) {
		t.destroyWindows()
		recreate = true
	}
	if recreate {
		if err := t.createWindows(); err != nil {
			t.logf("隐私屏：重新创建黑屏窗口失败：%v，已关闭隐私屏", err)
			return false
		}
		if err := t.setBlock(t.block); err != nil {
			t.logf("隐私屏：%v", err)
		}
		return true
	}
	for _, h := range t.wins {
		// Other programs' topmost windows (and the taskbar) come and go:
		// stay above them.
		win.SetWindowPos(h, win.HWND_TOPMOST, 0, 0, 0, 0,
			win.SWP_NOMOVE|win.SWP_NOSIZE|win.SWP_NOACTIVATE|win.SWP_NOOWNERZORDER|win.SWP_SHOWWINDOW)
	}
	return true
}

func sameMonitors(a, b []session.Monitor) bool {
	if len(a) != len(b) {
		return false
	}
	for i := range a {
		if a[i] != b[i] {
			return false
		}
	}
	return true
}

// followDesktop attaches the thread to the input desktop (service agent).
// The thread must have no windows or hooks.
func (t *privThread) followDesktop() {
	h, _, _ := procOpenInputDesktop.Call(0, 0, desktopGenericAll)
	if h == 0 {
		return
	}
	name := desktopName(h)
	old, _, _ := procGetThreadDesktop.Call(threadID())
	if r, _, e := procSetThreadDesktop.Call(h); r == 0 {
		procCloseDesktop.Call(h)
		t.logf("隐私屏：切换到桌面 %s 失败：%v", name, e)
		return
	}
	if t.ownsDesk && old != 0 {
		procCloseDesktop.Call(old)
	}
	t.ownsDesk = true
	if t.desktop != "" && t.desktop != name {
		t.logf("隐私屏：跟随输入桌面切换到 %s", name)
	}
	t.desktop = name
}

func (t *privThread) createWindows() error {
	mons := enumerateMonitorsGDI()
	if len(mons) == 0 {
		w := int(win.GetSystemMetrics(win.SM_CXSCREEN))
		h := int(win.GetSystemMetrics(win.SM_CYSCREEN))
		mons = []session.Monitor{{Width: w, Height: h, Primary: true}}
	}
	t.monitors = mons
	inst := win.GetModuleHandle(nil)
	title, _ := syscall.UTF16PtrFromString("隐私屏")
	var markers []session.PrivacyMarker
	for _, m := range mons {
		// Created plain first: the affinity is set before the window is
		// made layered and shown, so it is never on screen unprotected.
		h := win.CreateWindowEx(wsExTopmost|wsExToolWindow|wsExNoActivate, privClass, title, win.WS_POPUP,
			int32(m.X), int32(m.Y), int32(m.Width), int32(m.Height), 0, 0, inst, nil)
		if h == 0 {
			return fmt.Errorf("创建黑屏窗口失败：%v", syscall.GetLastError())
		}
		t.wins = append(t.wins, h)
		if err := setExcludeFromCapture(h); err != nil {
			return err
		}
		ex := win.GetWindowLong(h, win.GWL_EXSTYLE)
		win.SetWindowLong(h, win.GWL_EXSTYLE, ex|wsExLayered|wsExTransparent)
		procSetLayeredWindowAttributes.Call(uintptr(h), 0, 255, lwaAlpha)
		if !privacyTestMode() && !excludedFromCapture(h) {
			// Some builds reset the affinity on the style change.
			if err := setExcludeFromCapture(h); err != nil {
				return err
			}
		}
		win.SetWindowPos(h, win.HWND_TOPMOST, int32(m.X), int32(m.Y), int32(m.Width), int32(m.Height),
			win.SWP_NOACTIVATE|win.SWP_SHOWWINDOW|win.SWP_NOOWNERZORDER)
		win.ShowWindow(h, win.SW_SHOWNOACTIVATE)
		win.UpdateWindow(h)
		for i, c := range privacyMarkerColors {
			markers = append(markers, session.PrivacyMarker{
				X: m.X + i*markerSize + markerSize/2, Y: m.Y + markerSize/2,
				R: c[0], G: c[1], B: c[2],
			})
		}
	}
	t.mu.Lock()
	t.markers = markers
	t.mu.Unlock()
	return nil
}

func setExcludeFromCapture(h win.HWND) error {
	if privacyTestMode() {
		return nil
	}
	if err := procSetWindowDisplayAffinity.Find(); err != nil {
		return errors.New("本机系统没有 SetWindowDisplayAffinity（需要 Windows 10 2004 及以上）")
	}
	r, _, e := procSetWindowDisplayAffinity.Call(uintptr(h), wdaExcludeFromCapture)
	if r == 0 {
		return fmt.Errorf("无法把黑屏窗口排除在抓屏之外（SetWindowDisplayAffinity：%v），需要 Windows 10 2004 及以上并开启桌面合成", e)
	}
	if !excludedFromCapture(h) {
		return errors.New("本机系统不支持把窗口排除在抓屏之外（需要 Windows 10 2004 及以上）")
	}
	return nil
}

func excludedFromCapture(h win.HWND) bool {
	var v uint32
	r, _, _ := procGetWindowDisplayAffinity.Call(uintptr(h), uintptr(unsafe.Pointer(&v)))
	return r != 0 && v == wdaExcludeFromCapture
}

func (t *privThread) destroyWindows() {
	for _, h := range t.wins {
		win.ShowWindow(h, win.SW_HIDE)
	}
	for _, h := range t.wins {
		win.DestroyWindow(h)
	}
	t.wins = nil
	t.mu.Lock()
	t.markers = nil
	t.mu.Unlock()
}

// setBlock installs the keyboard hook (always: it watches for the local
// exit key) and, when blocking, the mouse hook, and switches dropping of
// local input on or off. Blocking uses our own low-level hooks rather than
// BlockInput, so the exit key still gets through.
func (t *privThread) setBlock(block bool) error {
	t.block = block
	privBlockText.Store(block)
	for _, h := range t.wins {
		win.InvalidateRect(h, nil, true)
	}
	inst := win.GetModuleHandle(nil)
	if t.kbHook == 0 {
		privMods = 0
		privHookTID.Store(t.tid)
		t.kbHook = setWindowsHookEx(whKeyboardLL, privKbdCB, inst, 0)
	}
	if !block {
		privBlocking.Store(false)
		if t.msHook != 0 {
			unhookWindowsHookEx(t.msHook)
			t.msHook = 0
		}
		if t.kbHook == 0 {
			t.logf("隐私屏：安装键盘钩子失败，本机退出快捷键不可用（断开连接后黑屏会自动移除）")
		}
		return nil
	}
	if t.msHook == 0 {
		t.msHook = setWindowsHookEx(whMouseLL, privMouseCB, inst, 0)
	}
	if t.kbHook == 0 || t.msHook == 0 {
		privBlocking.Store(false)
		if t.msHook != 0 {
			unhookWindowsHookEx(t.msHook)
			t.msHook = 0
		}
		return errors.New("屏蔽本机键盘鼠标失败（安装钩子被拒绝，可能被安全软件拦截）")
	}
	privBlocking.Store(true)
	return nil
}

func (t *privThread) unhook() {
	privBlocking.Store(false)
	if t.kbHook != 0 {
		unhookWindowsHookEx(t.kbHook)
		t.kbHook = 0
	}
	if t.msHook != 0 {
		unhookWindowsHookEx(t.msHook)
		t.msHook = 0
	}
}

// msLLHookStruct mirrors MSLLHOOKSTRUCT.
type msLLHookStruct struct {
	pt          win.POINT
	mouseData   uint32
	flags       uint32
	time        uint32
	dwExtraInfo uintptr
}

// privMods is the physical modifier state seen by the keyboard hook (only
// touched on the privacy thread, where the hook runs). Our own tracking,
// because blocked keys never reach the system's key state.
var privMods uint32

func modBit(vk uint32) uint32 {
	switch vk {
	case 0x11, 0xA2, 0xA3: // Ctrl
		return modCtrl
	case 0x12, 0xA4, 0xA5: // Alt
		return modAlt
	case 0x10, 0xA0, 0xA1: // Shift
		return modShift
	case 0x5B, 0x5C: // Win
		return modWin
	}
	return 0
}

func privKbdProc(nCode int32, wParam, lParam uintptr) (ret uintptr) {
	defer func() {
		if r := recover(); r != nil {
			ret = callNextHookEx(0, nCode, wParam, lParam)
		}
	}()
	if nCode == hcAction {
		kb := (*kbdLLHookStruct)(uintptrToPointer(lParam))
		if kb.flags&llkhfInjected == 0 {
			down := wParam == wmKeyDown || wParam == wmSysKeyDown
			if b := modBit(kb.vkCode); b != 0 {
				if down {
					privMods |= b
				} else {
					privMods &^= b
				}
			} else if kb.vkCode == privExitVK.Load() && privMods == privExitMods.Load() {
				// The local person's way out (never the viewer's injected
				// keys): swallow the key and end the privacy screen.
				if down && !privExitReq.Swap(true) {
					postThreadMessage(privHookTID.Load(), wmAppPrivacy, 0, 0)
				}
				return 1
			}
			if privBlocking.Load() {
				return 1
			}
		}
	}
	return callNextHookEx(0, nCode, wParam, lParam)
}

// Exit key (local person). Modifier bits.
const (
	modCtrl  = 1
	modAlt   = 2
	modShift = 4
	modWin   = 8
)

// DefaultPrivacyExitKey is the default [host] privacy_exit_key.
const DefaultPrivacyExitKey = "Ctrl+Alt+Shift+P"

var (
	privExitVK   atomic.Uint32
	privExitMods atomic.Uint32
	privExitText atomic.Value // string
	privExitReq  atomic.Bool
	privHookTID  atomic.Uint32
)

func init() {
	vk, mods, text, _ := ParsePrivacyExitKey(DefaultPrivacyExitKey)
	privExitVK.Store(vk)
	privExitMods.Store(mods)
	privExitText.Store(text)
}

// ParsePrivacyExitKey parses "Ctrl+Alt+Shift+P" style combinations: at least
// two of Ctrl / Alt / Shift / Win plus one letter, digit or F1-F12.
func ParsePrivacyExitKey(spec string) (vk, mods uint32, text string, err error) {
	parts := strings.Split(strings.ReplaceAll(spec, " ", ""), "+")
	var names []string
	for _, p := range parts {
		switch strings.ToLower(p) {
		case "ctrl", "control":
			mods |= modCtrl
		case "alt":
			mods |= modAlt
		case "shift":
			mods |= modShift
		case "win":
			mods |= modWin
		case "":
			return 0, 0, "", fmt.Errorf("快捷键格式错误：%q", spec)
		default:
			if vk != 0 {
				return 0, 0, "", fmt.Errorf("快捷键只能有一个普通键：%q", spec)
			}
			u := strings.ToUpper(p)
			switch {
			case len(u) == 1 && (u[0] >= 'A' && u[0] <= 'Z' || u[0] >= '0' && u[0] <= '9'):
				vk = uint32(u[0])
			case len(u) >= 2 && u[0] == 'F':
				n, e := strconv.Atoi(u[1:])
				if e != nil || n < 1 || n > 12 {
					return 0, 0, "", fmt.Errorf("不支持的按键：%q", p)
				}
				vk = uint32(0x70 + n - 1)
			default:
				return 0, 0, "", fmt.Errorf("不支持的按键：%q", p)
			}
			names = append(names, u)
		}
	}
	if vk == 0 {
		return 0, 0, "", fmt.Errorf("快捷键缺少普通键：%q", spec)
	}
	n := 0
	for _, b := range []uint32{modCtrl, modAlt, modShift, modWin} {
		if mods&b != 0 {
			n++
		}
	}
	if n < 2 {
		return 0, 0, "", fmt.Errorf("快捷键至少要两个修饰键（Ctrl / Alt / Shift / Win）：%q", spec)
	}
	var out []string
	for _, m := range []struct {
		b uint32
		s string
	}{{modCtrl, "Ctrl"}, {modAlt, "Alt"}, {modShift, "Shift"}, {modWin, "Win"}} {
		if mods&m.b != 0 {
			out = append(out, m.s)
		}
	}
	out = append(out, names...)
	return vk, mods, strings.Join(out, "+"), nil
}

// SetExitKey sets the local exit key ([host] privacy_exit_key); an invalid
// value keeps the previous one.
func (p *PrivacyScreen) SetExitKey(spec string) error {
	vk, mods, text, err := ParsePrivacyExitKey(spec)
	if err != nil {
		return err
	}
	privExitVK.Store(vk)
	privExitMods.Store(mods)
	privExitText.Store(text)
	return nil
}

// ExitKeyText is the exit key as shown on the black screen.
func (p *PrivacyScreen) ExitKeyText() string {
	s, _ := privExitText.Load().(string)
	return s
}

// LocalExit reports whether the windows went away because the local person
// pressed the exit key.
func (p *PrivacyScreen) LocalExit() bool {
	p.mu.Lock()
	t := p.thr
	p.mu.Unlock()
	return t != nil && t.localExit.Load()
}

func privMouseProc(nCode int32, wParam, lParam uintptr) (ret uintptr) {
	defer func() {
		if r := recover(); r != nil {
			ret = callNextHookEx(0, nCode, wParam, lParam)
		}
	}()
	if nCode == hcAction && privBlocking.Load() {
		ms := (*msLLHookStruct)(uintptrToPointer(lParam))
		if ms.flags&llmhfInjected == 0 || uint32(ms.dwExtraInfo)&miWPSignMask == miWPSignature {
			return 1
		}
	}
	return callNextHookEx(0, nCode, wParam, lParam)
}

func privWndProc(hwnd win.HWND, msg uint32, wParam, lParam uintptr) uintptr {
	switch msg {
	case win.WM_MOUSEACTIVATE:
		return maNoActivate
	case win.WM_NCHITTEST:
		return htTransparent
	case win.WM_ERASEBKGND:
		return 1
	case win.WM_CLOSE:
		return 0 // Alt+F4 must not close it
	case win.WM_PAINT:
		privPaint(hwnd)
		return 0
	}
	return win.DefWindowProc(hwnd, msg, wParam, lParam)
}

func rgb(r, g, b byte) uintptr { return uintptr(r) | uintptr(g)<<8 | uintptr(b)<<16 }

func fillRect(hdc win.HDC, rc *win.RECT, color uintptr) {
	br, _, _ := procCreateSolidBrush.Call(color)
	if br == 0 {
		return
	}
	procFillRect.Call(uintptr(hdc), uintptr(unsafe.Pointer(rc)), br)
	win.DeleteObject(win.HGDIOBJ(br))
}

func privFont(height int32, bold bool) win.HFONT {
	var lf win.LOGFONT
	lf.LfHeight = -height
	lf.LfWeight = 400
	if bold {
		lf.LfWeight = 700
	}
	lf.LfCharSet = 1 // DEFAULT_CHARSET
	lf.LfQuality = 5 // CLEARTYPE_QUALITY
	name, _ := syscall.UTF16FromString("Microsoft YaHei")
	copy(lf.LfFaceName[:], name)
	return win.CreateFontIndirect(&lf)
}

func privPaint(hwnd win.HWND) {
	var ps win.PAINTSTRUCT
	hdc := win.BeginPaint(hwnd, &ps)
	if hdc == 0 {
		return
	}
	defer win.EndPaint(hwnd, &ps)
	var rc win.RECT
	win.GetClientRect(hwnd, &rc)
	fillRect(hdc, &rc, rgb(0, 0, 0))
	for i, c := range privacyMarkerColors {
		m := win.RECT{Left: int32(i * markerSize), Top: 0, Right: int32((i + 1) * markerSize), Bottom: markerSize}
		fillRect(hdc, &m, rgb(c[0], c[1], c[2]))
	}
	h := rc.Bottom - rc.Top
	size := h / 24
	if size < 18 {
		size = 18
	}
	win.SetBkMode(hdc, win.TRANSPARENT)
	draw := func(text string, fontSize int32, color uintptr, top, bottom int32, bold bool) {
		f := privFont(fontSize, bold)
		old := win.SelectObject(hdc, win.HGDIOBJ(f))
		win.SetTextColor(hdc, win.COLORREF(color))
		r := win.RECT{Left: rc.Left, Top: top, Right: rc.Right, Bottom: bottom}
		s, _ := syscall.UTF16PtrFromString(text)
		win.DrawTextEx(hdc, s, -1, &r, win.DT_CENTER|win.DT_VCENTER|win.DT_SINGLELINE|win.DT_NOPREFIX, nil)
		win.SelectObject(hdc, old)
		win.DeleteObject(win.HGDIOBJ(f))
	}
	mid := rc.Top + h/2
	draw(privacyMessage, size, rgb(0xe8, 0xe8, 0xe8), mid-size*2, mid, true)
	sub := "远程协助结束后自动恢复"
	if privBlockText.Load() {
		sub = "本机键盘鼠标暂时不可用，远程协助结束后自动恢复"
	}
	draw(sub, size*5/9, rgb(0x90, 0x90, 0x90), mid+size/3, mid+size*3/2, false)
	draw("按 "+p0(privExitText.Load())+" 退出隐私屏", size*5/9, rgb(0xc8, 0xc8, 0xc8), mid+size*3/2, mid+size*8/3, true)
}

func p0(v interface{}) string {
	s, _ := v.(string)
	return s
}
