//go:build windows

package platform

import (
	"errors"
	"runtime"
	"sync"
	"sync/atomic"
	"syscall"
	"time"

	"github.com/lxn/win"
)

// KeyEvent is one keyboard transition captured by the low level hook.
type KeyEvent struct {
	Down     bool
	Extended bool
	VK       uint16
	Scan     uint16
}

// KeyHook captures every key press while the viewer window is in the
// foreground and suppresses it locally, so typing goes to the remote machine
// instead of the local one. A low level hook is used because walk's normal key
// events cannot see Tab, the arrow keys or the Windows key reliably (they are
// consumed by the dialog manager).
type KeyHook struct {
	target    atomic.Uintptr
	area      atomic.Uintptr // remote picture; keys are captured only while the pointer is over it
	suspended atomic.Bool
	events    chan KeyEvent
	escape    chan struct{}
	stopped   chan struct{}
	done      chan struct{}
	onKey     func(KeyEvent)

	threadID uint32
	hook     uintptr
	stopOnce sync.Once

	// Only touched from the hook thread.
	ctrl, alt, shift bool
	sentDown         [256]bool // keys whose press went to the remote side
}

var activeHook atomic.Pointer[KeyHook]

// StartKeyHook installs the hook on a dedicated, message pumping thread.
func StartKeyHook(target win.HWND, onKey func(KeyEvent)) (*KeyHook, error) {
	if target == 0 {
		return nil, errors.New("无效的窗口句柄")
	}
	h := &KeyHook{
		events:  make(chan KeyEvent, 1024),
		escape:  make(chan struct{}, 1),
		stopped: make(chan struct{}),
		done:    make(chan struct{}),
		onKey:   onKey,
	}
	h.target.Store(uintptr(target))

	ready := make(chan error, 1)
	go h.thread(ready)
	if err := <-ready; err != nil {
		return nil, err
	}
	return h, nil
}

func (h *KeyHook) thread(ready chan<- error) {
	runtime.LockOSThread()
	defer runtime.UnlockOSThread()

	h.threadID = win.GetCurrentThreadId()

	callback := syscall.NewCallback(keyHookProc)
	hook := setWindowsHookEx(whKeyboardLL, callback, win.GetModuleHandle(nil), 0)
	if hook == 0 {
		ready <- errors.New("安装键盘钩子失败（可能被安全软件拦截）")
		return
	}
	h.hook = hook
	activeHook.Store(h)
	ready <- nil

	defer func() {
		activeHook.Store(nil)
		unhookWindowsHookEx(hook)
		close(h.done)
	}()

	go h.dispatch()

	var msg win.MSG
	for {
		r := win.GetMessage(&msg, 0, 0, 0)
		if r == 0 || r == -1 {
			return
		}
		win.TranslateMessage(&msg)
		win.DispatchMessage(&msg)
	}
}

func (h *KeyHook) dispatch() {
	for {
		select {
		case <-h.stopped:
			return
		case ev := <-h.events:
			if h.onKey != nil {
				h.onKey(ev)
			}
		}
	}
}

// Stop removes the hook and shuts down its thread.
func (h *KeyHook) Stop() {
	h.stopOnce.Do(func() {
		close(h.stopped)
		postThreadMessage(h.threadID, wmQuit, 0, 0)
		select {
		case <-h.done:
		case <-time.After(2 * time.Second):
		}
	})
}

// keyHookProc runs on the hook thread for every key event of the system.
// It must stay fast and must never block.
func keyHookProc(nCode int32, wParam, lParam uintptr) (ret uintptr) {
	defer func() {
		if r := recover(); r != nil {
			// Never let a Go panic escape into the Windows hook chain.
			ret = callNextHookEx(0, nCode, wParam, lParam)
		}
	}()

	if nCode == hcAction {
		h := activeHook.Load()
		if h != nil {
			if h.suspended.Load() {
				return callNextHookEx(0, nCode, wParam, lParam)
			}
			kb := (*kbdLLHookStruct)(uintptrToPointer(lParam))
			down := wParam == wmKeyDown || wParam == wmSysKeyDown
			up := wParam == wmKeyUp || wParam == wmSysKeyUp
			vk := uint16(kb.vkCode)
			// The release of a key whose press went to the remote side goes
			// there too, even after the pointer left the picture or another
			// window was activated, so nothing stays held down remotely.
			// Auto-repeat of such a key keeps going there as well.
			if (up || down) && kb.flags&llkhfInjected == 0 && vk < 256 && h.sentDown[vk] {
				h.sentDown[vk] = down
				h.trackModifier(vk, down)
				select {
				case h.events <- KeyEvent{Down: down, Extended: kb.flags&llkhfExtended != 0, VK: vk, Scan: uint16(kb.scanCode)}:
				default:
				}
				return 1
			}
			if kb.flags&llkhfInjected == 0 && h.capturing() {
				if down || up {
					h.trackModifier(vk, down)

					// Local escape hatch: Ctrl+Alt+Shift+Q disconnects
					// without sending the combination to the host.
					if down && vk == vkV && h.ctrl && h.alt && h.shift {
						select {
						case h.escape <- struct{}{}:
						default:
						}
						return 1
					}
					// Alt+F4 keeps working locally: it closes the viewer.
					if vk == win.VK_F4 && h.alt {
						return callNextHookEx(0, nCode, wParam, lParam)
					}

					if vk < 256 {
						h.sentDown[vk] = down
					}
					ev := KeyEvent{
						Down:     down,
						Extended: kb.flags&llkhfExtended != 0,
						VK:       vk,
						Scan:     uint16(kb.scanCode),
					}
					select {
					case h.events <- ev:
					default:
					}
					return 1
				}
			}
		}
	}
	return callNextHookEx(0, nCode, wParam, lParam)
}

// capturing reports whether keys go to the remote computer: the viewer
// window is in the foreground, a live session is shown and the mouse pointer
// is over its picture. Elsewhere (pointer on the tab strip or toolbar, or
// another window active) Alt+Tab, the Windows key and typing stay local, so
// the viewer no longer holds the keyboard hostage (v1.17.3).
func (h *KeyHook) capturing() bool {
	target := h.target.Load()
	area := win.HWND(h.area.Load())
	// v2.0: the picture may be its own top-level window over the page, so
	// it counts as the viewer being in front too.
	fg := uintptr(win.GetForegroundWindow())
	if target == 0 || (fg != target && fg != uintptr(area)) {
		return false
	}
	if area == 0 || !win.IsWindowVisible(area) {
		return false
	}
	var pt win.POINT
	if !win.GetCursorPos(&pt) {
		return false
	}
	var r win.RECT
	if !win.GetWindowRect(area, &r) {
		return false
	}
	return pt.X >= r.Left && pt.X < r.Right && pt.Y >= r.Top && pt.Y < r.Bottom
}

// SetArea sets the window (the remote picture) the pointer has to be over
// for keys to be captured; 0 captures nothing.
func (h *KeyHook) SetArea(area win.HWND) {
	h.area.Store(uintptr(area))
}

func (h *KeyHook) trackModifier(vk uint16, down bool) {
	switch vk {
	case win.VK_CONTROL, win.VK_LCONTROL, win.VK_RCONTROL:
		h.ctrl = down
	case win.VK_MENU, win.VK_LMENU, win.VK_RMENU:
		h.alt = down
	case win.VK_SHIFT, win.VK_LSHIFT, win.VK_RSHIFT:
		h.shift = down
	}
}

// SetTarget changes which window must be in the foreground for keys to be
// captured. Pass 0 to pass every key through.
func (h *KeyHook) SetTarget(target win.HWND) {
	h.target.Store(uintptr(target))
}

// SetSuspended temporarily stops capturing keys, e.g. while a local popup
// menu is open.
func (h *KeyHook) SetSuspended(suspended bool) {
	h.suspended.Store(suspended)
}

// EscapeC fires when the local disconnect hotkey is pressed.
func (h *KeyHook) EscapeC() <-chan struct{} {
	return h.escape
}

// ThreadID returns the OS thread id that owns the hook message loop.
func (h *KeyHook) ThreadID() uint32 {
	return h.threadID
}
