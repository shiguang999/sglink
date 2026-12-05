//go:build windows

package platform

import (
	"sync"
	"unsafe"

	"github.com/lxn/win"
)

type keyState struct {
	scan     uint16
	extended bool
}

// InputSink injects the viewer's mouse and keyboard events into the local
// session through SendInput. All methods are serialized by a mutex because
// SendInput calls must keep their relative order.
type InputSink struct {
	mu      sync.Mutex
	keys    map[uint16]keyState
	buttons [3]bool

	// thr is set when desktop following is on: SendInput only reaches the
	// desktop of the calling thread, so injection runs on a thread that is
	// kept on the input desktop (lock screen and UAC included).
	thr *deskThread
}

// NewInputSink creates an input injector.
func NewInputSink() *InputSink {
	s := &InputSink{keys: make(map[uint16]keyState)}
	if followDesktop.Load() {
		s.thr = newDeskThread(256, nil)
	}
	return s
}

// run executes f in order: on the desktop thread when following, inline
// otherwise.
func (s *InputSink) run(f func()) {
	if s.thr != nil {
		s.thr.post(f)
		return
	}
	f()
}

// Close stops the injection thread, if any.
func (s *InputSink) Close() {
	if s.thr != nil {
		s.thr.do(func() {})
		s.thr.stop()
	}
}

func (s *InputSink) MouseMove(nx, ny int) {
	s.run(func() { s.mouseMove(nx, ny) })
}

func (s *InputSink) mouseMove(nx, ny int) {
	s.mu.Lock()
	defer s.mu.Unlock()
	sendPointerMove(nx, ny)
}

func (s *InputSink) MouseButton(button int, down bool) {
	s.run(func() { s.mouseButton(button, down) })
}

func (s *InputSink) mouseButton(button int, down bool) {
	flag, ok := pointerButtonFlag(button, down)
	if !ok {
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if button >= 0 && button < len(s.buttons) {
		s.buttons[button] = down
	}
	sendPointerFlags(flag, 0)
}

func (s *InputSink) MouseWheel(delta int) {
	s.run(func() { s.mouseWheel(delta) })
}

func (s *InputSink) mouseWheel(delta int) {
	if delta == 0 {
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	sendPointerFlags(win.MOUSEEVENTF_WHEEL, uint32(int32(delta)))
}

func (s *InputSink) Key(vk, scan uint16, extended, down bool) {
	s.run(func() { s.key(vk, scan, extended, down) })
}

func (s *InputSink) key(vk, scan uint16, extended, down bool) {
	if vk == 0 {
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()

	sendKey(vk, scan, extended, down)
	if down {
		s.keys[vk] = keyState{scan: scan, extended: extended}
	} else {
		delete(s.keys, vk)
	}
}

// ReleaseAll releases every key and button still held down. This is called
// when a session ends so the remote machine does not end up with a stuck
// modifier after the viewer disappears.
func (s *InputSink) ReleaseAll() {
	s.run(s.releaseAll)
}

func (s *InputSink) releaseAll() {
	s.mu.Lock()
	defer s.mu.Unlock()

	for i, down := range s.buttons {
		if down {
			if flag, ok := pointerButtonFlag(i, false); ok {
				sendPointerFlags(flag, 0)
			}
			s.buttons[i] = false
		}
	}
	for vk, st := range s.keys {
		sendKey(vk, st.scan, st.extended, false)
		delete(s.keys, vk)
	}
	// Paranoia: always release the common modifiers, even if we lost track.
	for _, vk := range []uint16{win.VK_SHIFT, win.VK_LSHIFT, win.VK_RSHIFT, win.VK_CONTROL, win.VK_LCONTROL, win.VK_RCONTROL, win.VK_MENU, win.VK_LMENU, win.VK_RMENU} {
		sendKey(vk, 0, false, false)
	}
}

func sendPointerMove(nx, ny int) {
	if nx < 0 {
		nx = 0
	} else if nx > 65535 {
		nx = 65535
	}
	if ny < 0 {
		ny = 0
	} else if ny > 65535 {
		ny = 65535
	}

	in := win.MOUSE_INPUT{Type: win.INPUT_MOUSE}
	in.Mi.Dx = int32(nx)
	in.Mi.Dy = int32(ny)
	in.Mi.DwFlags = win.MOUSEEVENTF_MOVE | win.MOUSEEVENTF_ABSOLUTE | win.MOUSEEVENTF_VIRTUALDESK
	win.SendInput(1, unsafe.Pointer(&in), int32(unsafe.Sizeof(in)))
}

func sendPointerFlags(flags uint32, data uint32) {
	in := win.MOUSE_INPUT{Type: win.INPUT_MOUSE}
	in.Mi.MouseData = data
	in.Mi.DwFlags = flags
	win.SendInput(1, unsafe.Pointer(&in), int32(unsafe.Sizeof(in)))
}

func pointerButtonFlag(button int, down bool) (uint32, bool) {
	switch button {
	case 0:
		if down {
			return win.MOUSEEVENTF_LEFTDOWN, true
		}
		return win.MOUSEEVENTF_LEFTUP, true
	case 1:
		if down {
			return win.MOUSEEVENTF_RIGHTDOWN, true
		}
		return win.MOUSEEVENTF_RIGHTUP, true
	case 2:
		if down {
			return win.MOUSEEVENTF_MIDDLEDOWN, true
		}
		return win.MOUSEEVENTF_MIDDLEUP, true
	}
	return 0, false
}

func sendKey(vk, scan uint16, extended, down bool) {
	in := win.KEYBD_INPUT{Type: win.INPUT_KEYBOARD}
	in.Ki.WVk = vk
	in.Ki.WScan = scan

	var flags uint32
	if extended {
		flags |= win.KEYEVENTF_EXTENDEDKEY
	}
	if !down {
		flags |= win.KEYEVENTF_KEYUP
	}
	in.Ki.DwFlags = flags

	win.SendInput(1, unsafe.Pointer(&in), int32(unsafe.Sizeof(in)))
}
